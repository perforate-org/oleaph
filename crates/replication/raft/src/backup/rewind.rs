//! The state every shard had at one moment, made again from images of the
//! shards and the entries their logs committed after them.
//!
//! A shard's log holds the commands it applied, each with the moment its
//! leader stamped it with, and applying them in order gives the same state
//! anywhere. So an image and the entries after it give the shard as it was
//! at any moment since: [`Rewind`] applies them up to the last one that
//! leaves the shard's clock at or before the moment, and no further.
//!
//! - **One moment on every shard.** A transaction across shards commits at
//!   one moment on all of them (`specs/snapshot`). Where that is past the
//!   moment asked for, no shard applies it. Where it is not, its primary
//!   does, since the commit is as late as the primary's clock; another
//!   shard may have been told later, and then holds its part prepared, as
//!   the part prepared before the commit. [`Rewind::finish`] settles such
//!   parts as the primary decided them, as a [`Backup`] does. The invariant `restores` of the spec checks this.
//! - **Splits.** A split is an entry of the shard it splits: applying it
//!   makes the new shard too, whose own entries go on from there. A split
//!   moves no clock, so it applies if the entries before it do.
//! - **Apps.** An entry that calls an app names it alone, and the shard's
//!   state says which version it ran. So the bodies of the versions of that
//!   time are to be had: see [`Rewind::reading_from`].
//! - **Where the new cluster starts.** A backup starts a shard's new log
//!   after the last entry the rewind saw of the old one, applied or not,
//!   so that what the new cluster reports of the shard is newer than
//!   anything the old one did.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use oleaph_cft::{Entry, Footprint, Index};
use oleaph_levels::{Course, Release};
use oleaph_shard::{Shard, ShardId, ShardState};
use oleaph_storage::{Deadline, Digest, Modules};

use crate::backup::Backup;
use crate::backup::rewind::deed::Deed;
use crate::backup::rewind::track::Track;
use crate::error::SnapshotDamage;
use crate::replica::cft::machine::{Carried, Held as Kept};
use crate::snapshot::SnapshotBytes;

pub(crate) mod deed;
mod track;

/// The shards of a cluster on their way to one moment.
#[derive(Debug)]
pub struct Rewind {
    to: Deadline,
    tracks: BTreeMap<ShardId, Track>,
    /// What has the bodies of the apps, if not this process.
    modules: Option<Arc<dyn Modules>>,
}

/// What became of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Played {
    /// The shard was at the entry by the moment.
    Before,
    /// The entry, or one before it, is past the moment: the shard stays as
    /// it is.
    After,
    /// The shard's state held the entry already.
    Known,
    /// There is no such shard yet: no image started it, and no split made
    /// it by the moment, as far as the entries so far tell.
    Unborn,
}

/// Why images and entries do not lead to a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unplayable {
    /// No shard has an image of before the moment.
    #[error("the archive begins after the moment asked for")]
    Early,
    /// The image was taken after the moment.
    #[error("the image of {shard} is of {} ns, after the moment asked for", clock.nanos())]
    Late {
        /// The shard.
        shard: ShardId,
        /// What its clock shows.
        clock: Deadline,
    },
    /// An image does not decode.
    #[error("an image is damaged: {0}")]
    Damaged(#[from] SnapshotDamage),
    /// An entry holds no order of a shard's log.
    #[error("entry {} of {shard} does not decode", index.get())]
    Garbled {
        /// The shard.
        shard: ShardId,
        /// The entry.
        index: Index,
    },
    /// Entries of the shard's log are missing.
    #[error("the entries of {shard} from {} to before {} are missing", next.get(), found.get())]
    Gap {
        /// The shard.
        shard: ShardId,
        /// The entry that was to come.
        next: Index,
        /// The one that came.
        found: Index,
    },
    /// A call ran an app of which the body is not to be had: what the shard
    /// was after it cannot be told.
    #[error("{shard} called an app at entry {}, and the body of its version is missing", index.get())]
    Lacking {
        /// The shard.
        shard: ShardId,
        /// The entry.
        index: Index,
        /// The body.
        body: Digest,
    },
    /// The entries of the shard's log end before the moment.
    #[error("the entries of {shard} reach {} ns alone", clock.nanos())]
    Short {
        /// The shard.
        shard: ShardId,
        /// What its clock shows after the last.
        clock: Deadline,
    },
}

impl Rewind {
    /// To the moment `to`, no shard at hand yet.
    #[must_use]
    pub const fn to(to: Deadline) -> Self {
        Self {
            to,
            tracks: BTreeMap::new(),
            modules: None,
        }
    }

    /// The same, with the bodies of the apps that the shards call from
    /// `modules`, which has each at once or not at all: before any shard
    /// starts.
    #[must_use]
    pub fn reading_from(self, modules: Arc<dyn Modules>) -> Self {
        Self {
            modules: Some(modules),
            ..self
        }
    }

    /// Starts a shard from `image`, the snapshot a replica of it stored.
    /// Start each shard with the last image that is not late, before
    /// anything plays: one a split makes later keeps its image.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Late`] when the image is of after the moment, and
    /// [`Unplayable::Damaged`] when it does not decode.
    pub fn start(&mut self, image: &SnapshotBytes) -> Result<(), Unplayable> {
        let (held, state) = image.decode::<Kept>(Release::OURS)?;
        let shard = state.shard().id();
        let clock = state.kv().now();
        if clock > self.to {
            return Err(Unplayable::Late { shard, clock });
        }
        let footprint = held.footprint();
        let state = reading(state, self.modules.clone());
        let track = Track::new(state, held.into_applied(), footprint);
        drop(self.tracks.insert(shard, track));
        Ok(())
    }

    /// Starts `shard` as it was founded: empty, on `course`, its log starting
    /// after `founded`.
    pub fn found(&mut self, shard: Shard, founded: Index, course: Course) {
        let id = shard.id();
        let state = reading(crate::keys::founded(shard), self.modules.clone());
        let track = Track::new(state, (founded, Carried::new(course)), Footprint::NONE);
        drop(self.tracks.insert(id, track));
    }

    /// Plays `entry`, the one the log of `shard` committed at `index`: the
    /// next of the shard's, or one it knows.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Gap`] when an entry before it is missing, and
    /// [`Unplayable::Garbled`] when it holds no order.
    pub fn play(
        &mut self,
        shard: ShardId,
        index: Index,
        entry: &Entry,
    ) -> Result<Played, Unplayable> {
        let Some(track) = self.tracks.get_mut(&shard) else {
            return Ok(Played::Unborn);
        };
        let (played, right) = track.play(self.to, index, entry)?;
        if let Some(right) = right {
            // One an image started is further than the split.
            let _track: &mut Track = self.tracks.entry(right.shard()).or_insert(right);
        }
        Ok(played)
    }

    /// What the last entry of `shard` that played did, and its footprint after
    /// that.
    pub(super) fn last(&self, shard: ShardId) -> Option<(&Deed, Footprint)> {
        self.tracks.get(&shard).map(Track::last)
    }

    /// Whether every shard at hand is at the moment, so that no entry may
    /// change it further.
    #[must_use]
    pub fn is_there(&self) -> bool {
        self.tracks.values().all(Track::is_there)
    }

    /// The state of `shard` as far as its entries led, if it started.
    pub(super) fn into_state(mut self, shard: ShardId) -> Option<ShardState> {
        self.tracks.remove(&shard).map(Track::into_state)
    }

    /// Each shard's state at the moment, for a new cluster to start from.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Short`] when a shard's entries do not reach past the
    /// moment, so that more of before it may be missing.
    pub fn finish(self) -> Result<Backup, Unplayable> {
        let shards = self
            .tracks
            .into_iter()
            .map(|(shard, track)| track.finish().map(|held| (shard, held)));
        let shards = shards.collect::<Result<_, _>>()?;
        let mut backup = Backup { shards };
        backup.settle();
        Ok(backup)
    }
}

/// One shard on its way from an image to an entry of its log, whatever the
/// moment: how an archive is checked.
#[derive(Debug)]
pub(super) struct Replay {
    track: Track,
    until: Index,
}

impl Replay {
    /// From `image` to the state after the entry `until`, with the bodies of
    /// the apps it calls from `modules`.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Damaged`] when the image does not decode.
    pub(super) fn of(
        image: &SnapshotBytes,
        until: Index,
        modules: Arc<dyn Modules>,
    ) -> Result<Self, Unplayable> {
        let (held, state) = image.decode::<Kept>(Release::OURS)?;
        let footprint = held.footprint();
        let state = state.reading_from(modules);
        Ok(Self {
            track: Track::new(state, held.into_applied(), footprint),
            until,
        })
    }

    /// Plays `entry`, at `index`, unless it is past the end, as
    /// [`Rewind::play`] does. What a split hands to a new shard is dropped.
    ///
    /// # Errors
    ///
    /// Those of [`Rewind::play`].
    pub(super) fn play(&mut self, index: Index, entry: &Entry) -> Result<Played, Unplayable> {
        if index > self.until {
            return Ok(Played::After);
        }
        let (played, _right) = self.track.play(Deadline::MAX, index, entry)?;
        Ok(played)
    }

    /// Whether every entry to the end played.
    pub(super) fn is_there(&self) -> bool {
        self.track.seen() >= self.until
    }

    /// What the shard's clock shows after the last entry it played.
    pub(super) const fn clock(&self) -> Deadline {
        self.track.clock()
    }

    /// Whether it is at the state of which a snapshot has `meta` and the chunks
    /// of these `digests`.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub(super) fn is_at(&self, meta: &[u8], digests: &[[u8; 32]]) -> io::Result<bool> {
        self.track.is_at(meta, digests)
    }
}

/// `state`, with the bodies of its apps from `modules`, if given.
fn reading(state: ShardState, modules: Option<Arc<dyn Modules>>) -> ShardState {
    match modules {
        Some(modules) => state.reading_from(modules),
        None => state,
    }
}

#[cfg(test)]
mod tests;
