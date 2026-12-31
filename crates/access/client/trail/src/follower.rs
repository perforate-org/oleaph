//! Whoever follows what a space changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem::take;

use futures_util::future::join_all;
use oleaph_client::{Call, Error as Unread, Reply, Request, Shards, Since, Snapshot};
use oleaph_consensus::{History, NodeId};
use oleaph_feed::{Act, Changes, Entry};
use oleaph_gql::Catalog;
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, group};

/// Why it is not told what a space changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The client knows no shards of the space: there is no such space, or not
    /// yet.
    #[error("no shards of {0} are known")]
    Unmapped(SpaceId),
    /// The space does not keep what it changes.
    #[error("{0} does not keep what it changes")]
    Unkept(SpaceId),
    /// Some of it is kept no more, on any replica: what committed after this
    /// moment is.
    #[error("what changed before {} is kept no more", .0.nanos())]
    Forgotten(Deadline),
    /// A shard did not answer in time: it may the next time.
    #[error("shard {0} did not answer")]
    Unanswered(ShardId),
    /// What the space holds could not be read.
    #[error(transparent)]
    Unread(#[from] Unread),
    /// A shard failed, or answered what was not asked.
    #[error("shard {0} failed: {1}")]
    Failed(ShardId, String),
}

impl Error {
    /// Whether it may go well to ask again: a shard was not there, or changed
    /// hands, or showed another moment than was asked for.
    #[must_use]
    pub const fn is_passing(&self) -> bool {
        matches!(
            self,
            Self::Unanswered(_)
                | Self::Unread(Unread::Unanswered | Unread::Unsettled(_) | Unread::Misrouted(_))
        )
    }
}

/// All that a space changed at one moment: what one transaction did, or some
/// that committed at once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Moment {
    /// When.
    pub at: Deadline,
    /// The changes, in order on each shard.
    pub acts: Vec<Act>,
}

/// Follows what a space changes from some moment on.
#[derive(Debug)]
pub struct Follower<S> {
    shards: S,
    space: SpaceId,
    /// All that committed up to then was told.
    told: Deadline,
    parts: BTreeMap<ShardId, Part>,
}

/// What is known of what one shard changed.
#[derive(Debug)]
struct Part {
    /// All of it up to this moment.
    until: Deadline,
    /// What of that is yet to be told, in order.
    ahead: VecDeque<Entry>,
    /// The shard as the space's map has it: the ones it was split into by then
    /// are followed too.
    mapped: Epoch,
    /// The shard as it told last.
    seen: Epoch,
}

impl Part {
    /// Whether the shard changed hands since those followed were learned.
    fn is_ahead_of_the_map(&self) -> bool {
        self.seen > self.mapped
    }

    fn hear(&mut self, shard: &Shard, changes: Changes) {
        self.seen = shard.epoch();
        self.until = changes.until;
        self.ahead.extend(changes.entries);
    }
}

impl<S: Shards + Sync> Follower<S> {
    /// Follows what `space` changes past `after`.
    #[must_use]
    pub const fn new(shards: S, space: SpaceId, after: Deadline) -> Self {
        Self {
            shards,
            space,
            told: after,
            parts: BTreeMap::new(),
        }
    }

    /// The space as it was at the moment up to which all was told.
    pub(crate) const fn snapshot(&self) -> Snapshot<'_, S> {
        Snapshot::at(&self.shards, self.space, self.told)
    }

    /// What the labels and the properties of the space are called now.
    ///
    /// # Errors
    ///
    /// When its shard does not tell.
    pub async fn names(&self) -> Result<Catalog, Error> {
        let now = Snapshot::now(&self.shards, self.space);
        let held = now.values([group::catalog()]).await?;
        let held = held.into_iter().flatten().next();
        let read = held.map(|bytes| Catalog::decode(&bytes)).transpose();
        let names = read.map_err(|error| Unread::Failed(error.to_string()))?;
        Ok(names.unwrap_or_default())
    }

    /// The moment up to which all was told: where to go on from.
    #[must_use]
    pub const fn told(&self) -> Deadline {
        self.told
    }

    /// Some of what the space changed next, in order, up to `until`:
    /// nothing when there is nothing, or some shard has yet to tell.
    ///
    /// # Errors
    ///
    /// When a shard does not tell. What the others told is not lost.
    pub async fn next(&mut self, until: Deadline) -> Result<Vec<Moment>, Error> {
        if self.parts.is_empty() {
            self.learn().await?;
        }
        self.ask(until).await?;
        if self.parts.values().any(Part::is_ahead_of_the_map) {
            // Another shard may have changed something meanwhile.
            self.learn().await?;
            return Ok(Vec::new());
        }
        Ok(self.tell())
    }

    /// Learns which shards the space has.
    async fn learn(&mut self) -> Result<(), Error> {
        let known = self.shards.refresh_of(self.space).await;
        let known = known.ok_or(Error::Unmapped(self.space))?;
        for shard in known {
            let part = self.parts.entry(shard.id()).or_insert_with(|| Part {
                until: self.told,
                ahead: VecDeque::new(),
                mapped: shard.epoch(),
                seen: shard.epoch(),
            });
            part.mapped = part.mapped.max(shard.epoch());
        }
        Ok(())
    }

    /// Asks each shard of which nothing is ahead what it changed up to `until`.
    async fn ask(&mut self, until: Deadline) -> Result<(), Error> {
        let behind = self.parts.iter();
        let behind = behind.filter(|(_, part)| part.ahead.is_empty() && part.until < until);
        let asked = behind.map(|(id, part)| {
            let (this, id) = (&*self, *id);
            let since = Since::new(part.until, until);
            async move { (id, this.changed(id, since).await) }
        });
        let mut outcome = Ok(());
        for (id, answer) in join_all(asked).await {
            match (answer, self.parts.get_mut(&id)) {
                (Ok((shard, changes)), Some(part)) => part.hear(&shard, changes),
                (Ok(_), None) => {}
                (Err(error), _) => outcome = Err(error),
            }
        }
        outcome
    }

    /// What the shard `id` changed, as its leader tells, or another of its
    /// replicas when that has not all of it: no single member of a committee is
    /// believed, and all of them were asked at once.
    async fn changed(&self, id: ShardId, since: Since) -> Result<(Shard, Changes), Error> {
        let call = Call::History(since);
        let reply = self.shards.call(id, call.clone()).await;
        let forgotten = match self.heard(id, reply) {
            Err(Error::Forgotten(moment)) => moment,
            heard => return heard,
        };
        let trusted = match self.shards.assurance(self.space) {
            Some(Assurance::Cft) => self.shards.holders(id).unwrap_or_default(),
            Some(Assurance::Bft | _) | None => BTreeSet::new(),
        };
        let found = self.elsewhere(id, &trusted, &call).await;
        found.ok_or(Error::Forgotten(forgotten))
    }

    /// What one of `holders` tells that has all of it.
    async fn elsewhere(
        &self,
        id: ShardId,
        holders: &BTreeSet<NodeId>,
        call: &Call,
    ) -> Option<(Shard, Changes)> {
        for node in holders {
            let request = Request::Shard(id, call.clone());
            let reply = self.shards.ask_one(*node, request).await;
            if let Ok(heard) = self.heard(id, reply) {
                return Some(heard);
            }
        }
        None
    }

    fn heard(&self, id: ShardId, reply: Option<Reply>) -> Result<(Shard, Changes), Error> {
        match reply {
            Some(Reply::History(history)) => match *history {
                History::Changed { shard, changes } => Ok((shard, changes)),
                History::Forgotten(since) => Err(Error::Forgotten(since)),
                History::Unkept | _ => Err(Error::Unkept(self.space)),
            },
            None | Some(Reply::NotLeader(_) | Reply::NoReplica) => Err(Error::Unanswered(id)),
            Some(other) => Err(Error::Failed(id, format!("{other:?}"))),
        }
    }

    /// What every shard told all of.
    fn tell(&mut self) -> Vec<Moment> {
        let until = self.parts.values().map(|part| part.until).min();
        let until = until.unwrap_or(self.told);
        let mut moments: BTreeMap<Deadline, Vec<Act>> = BTreeMap::new();
        for part in self.parts.values_mut() {
            let ahead = take(&mut part.ahead);
            for entry in ahead {
                if entry.moment <= until {
                    moments.entry(entry.moment).or_default().extend(entry.acts);
                } else {
                    part.ahead.push_back(entry);
                }
            }
        }
        self.told = until;
        let moments = moments.into_iter();
        moments.map(|(at, acts)| Moment { at, acts }).collect()
    }
}
