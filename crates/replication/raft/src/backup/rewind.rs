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
use std::sync::Arc;

use oleaph_cft::{Entry, Fast, Index, Payload};
use oleaph_codec::DecodeError;
use oleaph_levels::{Course, Release};
use oleaph_shard::{Applied, Shard, ShardId, ShardState, Split};
use oleaph_storage::{Chance, Command, Deadline, Digest, Memory, Modules, Sure as _, Version};

use crate::backup::Backup;
use crate::error::SnapshotDamage;
use crate::replica::cft::machine::{Carried, Held as Kept, Passage};
use crate::replica::cft::order::Logged;
use crate::snapshot::SnapshotBytes;

/// The shards of a cluster on their way to one moment.
#[derive(Debug)]
pub struct Rewind {
    to: Deadline,
    tracks: BTreeMap<ShardId, Track>,
    /// What has the bodies of the apps, if not this process.
    modules: Option<Arc<dyn Modules>>,
}

/// One shard on its way.
#[derive(Debug)]
struct Track {
    state: ShardState,
    carried: Carried,
    /// The last entry it saw.
    seen: Index,
    reach: Reach,
}

/// How far a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Entries before the moment may still come.
    Under,
    /// An entry past the moment came: the state is the one asked for.
    There,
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
        let track = Track::new(reading(state, self.modules.clone()), held.into_applied());
        drop(self.tracks.insert(shard, track));
        Ok(())
    }

    /// Starts `shard` as it was founded: empty, on `course`, its log starting
    /// after `founded`.
    pub fn found(&mut self, shard: Shard, founded: Index, course: Course) {
        let id = shard.id();
        let state = reading(crate::keys::founded(shard), self.modules.clone());
        let track = Track::new(state, (founded, Carried::new(course)));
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
            let _track: &mut Track = self.tracks.entry(right.state.shard().id()).or_insert(right);
        }
        Ok(played)
    }

    /// Whether every shard at hand is at the moment, so that no entry may
    /// change it further.
    #[must_use]
    pub fn is_there(&self) -> bool {
        self.tracks
            .values()
            .all(|track| track.reach == Reach::There)
    }

    /// The state of `shard` as far as its entries led, if it started.
    pub(super) fn into_state(mut self, shard: ShardId) -> Option<ShardState> {
        self.tracks.remove(&shard).map(|track| track.state)
    }

    /// Each shard's state at the moment, for a new cluster to start from.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Short`] when a shard's entries do not reach past the
    /// moment, so that more of before it may be missing.
    pub fn finish(self) -> Result<Backup, Unplayable> {
        let shards = self.tracks.into_iter().map(|(shard, track)| {
            if track.reach == Reach::There {
                let held = super::Held {
                    applied: track.seen.get(),
                    course: track.carried.course(),
                    state: track.state,
                };
                Ok((shard, held))
            } else {
                let clock = track.state.kv().now();
                Err(Unplayable::Short { shard, clock })
            }
        });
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
        Ok(Self {
            track: Track::new(state.reading_from(modules), held.into_applied()),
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
        self.track.seen >= self.until
    }

    /// The last entry it played, and what goes on from there and the state, as
    /// of it.
    pub(super) const fn at(&self) -> ((Index, &Carried), &ShardState) {
        let track = &self.track;
        ((track.seen, &track.carried), &track.state)
    }
}

/// `state`, with the bodies of its apps from `modules`, if given.
fn reading(state: ShardState, modules: Option<Arc<dyn Modules>>) -> ShardState {
    match modules {
        Some(modules) => state.reading_from(modules),
        None => state,
    }
}

impl Track {
    /// A shard whose state holds its log up to `seen`, which goes on with
    /// `carried`.
    fn new(state: ShardState, (seen, carried): (Index, Carried)) -> Self {
        Self {
            state,
            carried,
            seen,
            reach: Reach::Under,
        }
    }

    /// Plays `entry`, at `index`, unless it is past `to`: what became of
    /// it, and the new shard it makes, when it is a split that applies.
    fn play(
        &mut self,
        to: Deadline,
        index: Index,
        entry: &Entry,
    ) -> Result<(Played, Option<Self>), Unplayable> {
        if index <= self.seen {
            return Ok((Played::Known, None));
        }
        if self.reach == Reach::There {
            self.seen = index;
            return Ok((Played::After, None));
        }
        let shard = self.state.shard().id();
        if let Some(next) = self.seen.next().filter(|next| *next < index) {
            return Err(Unplayable::Gap {
                shard,
                next,
                found: index,
            });
        }
        self.seen = index;
        self.carried.pledge_mut().enter(entry.term());
        let right = self
            .next(to, index, entry)
            .map_err(|_: DecodeError| Unplayable::Garbled { shard, index })?;
        if let Some(body) = self.state.kv().lacked() {
            return Err(Unplayable::Lacking { shard, index, body });
        }
        let played = match self.reach {
            Reach::Under => Played::Before,
            Reach::There => Played::After,
        };
        Ok((played, right))
    }

    /// Plays `entry`, the next one, at `index`.
    fn next(
        &mut self,
        to: Deadline,
        index: Index,
        entry: &Entry,
    ) -> Result<Option<Self>, DecodeError> {
        match entry.payload() {
            Payload::Command(command) | Payload::Firm(command) => self.order(to, index, command),
            Payload::Fast(fast) => {
                self.fast(to, index, fast)?;
                Ok(None)
            }
            Payload::Drop(id) => {
                self.carried.gates_mut().drop_write(*id);
                Ok(None)
            }
            Payload::Blank | Payload::Change(_) => Ok(None),
            _ => Err(DecodeError::Invalid),
        }
    }

    /// Plays the write `fast` on the fast path, as a replica's machine
    /// applies it.
    fn fast(&mut self, to: Deadline, index: Index, fast: &Fast) -> Result<(), DecodeError> {
        if self.carried.gates_mut().pass(fast) == Passage::Applies {
            let (moment, chance, command) =
                match Logged::decode(self.carried.level(), fast.command())? {
                    Logged::Command(moment, chance, command) => (moment, chance, command),
                    Logged::Foreign => return Ok(()),
                    Logged::Split(..)
                    | Logged::Meet(..)
                    | Logged::Pledge(_)
                    | Logged::Course(_) => {
                        return Err(DecodeError::Invalid);
                    }
                };
            if let Some(applied) = self.command(to, index, (moment, chance, command)) {
                self.carried.gates_mut().passed(fast.id(), &applied);
            }
        }
        Ok(())
    }

    /// Plays the order `encoded`: the new shard it makes, when it is a
    /// split that applies.
    fn order(
        &mut self,
        to: Deadline,
        index: Index,
        encoded: &[u8],
    ) -> Result<Option<Self>, DecodeError> {
        match Logged::decode(self.carried.level(), encoded)? {
            Logged::Command(moment, chance, command) => {
                let _applied = self.command(to, index, (moment, chance, command));
                Ok(None)
            }
            Logged::Split(moment, split, _) => Ok(self.split((index, moment), &split)),
            Logged::Meet(..) | Logged::Foreign => Ok(None),
            Logged::Pledge(moment) => {
                self.carried.pledge_mut().raise(moment);
                Ok(None)
            }
            Logged::Course(next) => {
                let _course = self.carried.take(next, Release::OURS)?;
                Ok(None)
            }
        }
    }

    /// Applies `command`, stamped with `moment`, at `index`, unless it
    /// would move the shard's clock past `to`: then the shard is there.
    fn command(
        &mut self,
        to: Deadline,
        index: Index,
        (moment, chance, command): (Deadline, Chance, Command),
    ) -> Option<Applied> {
        let moment = self.carried.pledge().applies_at(moment);
        if self.state.now_after(moment, &command) > to {
            self.reach = Reach::There;
            return None;
        }
        let version = Version::new(index.get());
        Some(
            self.state
                .apply_drawing((version, moment), (command, chance), |_| {})
                .sure(),
        )
    }

    /// Splits the shard at `index`, an entry its leader stamped with
    /// `moment`, as `split` asks: the new shard, whose log starts there, when
    /// it applies.
    fn split(&mut self, (index, moment): (Index, Deadline), split: &Split) -> Option<Self> {
        let (_, right) = self.state.split(split, Memory::default()).sure().ok()?;
        Some(Self::new(right, (index, self.carried.parted(moment))))
    }
}

#[cfg(test)]
mod tests;
