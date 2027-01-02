//! Recording what the committees of this node's BFT shards decided in the
//! archive: see [`Chronicle`].
//!
//! Each member records its shards for itself, so that whoever runs it need
//! not ask the others for a past they may have lost, or changed. Two
//! members that share an archive write the same heights twice, which does
//! no harm.
//!
//! What they recorded of a shard that they deleted since goes on being trimmed,
//! and goes itself once no moment is kept that the shard was there at.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_bft::dag::{Inventory, Stretch, Trailed};
use oleaph_bft::{Epoch, Height, Time};
use oleaph_consensus::Replicated as _;
use oleaph_net::BftReplica;
use oleaph_raft::{Archive, Broken};
use oleaph_shard::ShardId;
use tokio::task::JoinSet;

use crate::charter::Committees;
use crate::charter::lineage::{self, Cradles, Removed};
use crate::charter::past::chronicle::{Chronicle, Kept, Told};
use crate::chores::archive::TRIMMED;
use crate::chores::archive::bodies::is_recent;

/// About how many bytes of heights one file holds.
const PAGE: u64 = 4 << 20;

/// How many bytes of heights are recorded at least before the next state.
const FEW: u64 = 1 << 20;

/// About how many bytes a part of a state holds, at most.
const PART: u64 = 256 << 10;

/// How long the last state serves at most: playing the heights after it
/// takes longer the more there are.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How far past the time a state was kept at its shard's clock may be, more
/// than which no transaction across shards commits ahead: a state may serve
/// only moments that much later.
const AHEAD: Duration = Duration::from_secs(10);

/// The records of this node's BFT shards.
#[derive(Debug)]
pub struct Lines {
    archive: Archive,
    /// Where the node keeps what the shards that splits made started from.
    births: Cradles,
    /// How long the archive gives moments back.
    kept: Duration,
    each: BTreeMap<ShardId, Line>,
    /// The height each shard was at when the last round began.
    seen: BTreeMap<ShardId, Height>,
    /// The records of the shards that the node deleted.
    past: BTreeMap<ShardId, Past>,
}

/// What a node last did about the record of a shard that it deleted.
#[derive(Debug, Clone, Copy)]
enum Past {
    /// Removed what no moment kept needs, then.
    Trimmed(SystemTime),
    /// Removed all of it.
    Erased,
}

/// How far the record of a shard goes.
#[derive(Debug)]
struct Line {
    chronicle: Chronicle,
    /// The last height it holds.
    height: Height,
    /// The last height it holds a certificate of, as far as this node
    /// knows.
    shown: Height,
    epoch: Epoch,
    state: Option<State>,
    /// How many bytes of heights came after that state, as far as this node
    /// knows.
    logged: u64,
    trimmed: Option<SystemTime>,
}

/// The last state a record holds.
#[derive(Debug)]
struct State {
    kept: Kept,
    /// What it is made of.
    inventory: Inventory,
}

impl Lines {
    /// Records in `archive`, which keeps the moments of the last `kept`, of a
    /// node that keeps its replicas in `births`.
    #[must_use]
    pub const fn new(archive: Archive, kept: Duration, births: Cradles) -> Self {
        Self {
            archive,
            births,
            kept,
            each: BTreeMap::new(),
            seen: BTreeMap::new(),
            past: BTreeMap::new(),
        }
    }

    /// The same records, whose ends are read from the archive again.
    #[must_use]
    pub fn afresh(&self) -> Self {
        Self {
            seen: self.seen.clone(),
            ..Self::new(self.archive.clone(), self.kept, self.births.clone())
        }
    }

    /// Those of `committees` that applied nothing since the last time.
    pub fn resting(&mut self, committees: &Committees) -> Vec<Arc<BftReplica>> {
        let at = |(shard, replica): (&ShardId, &Arc<BftReplica>)| (*shard, replica.height());
        let seen = committees.iter().map(at).collect();
        let before = std::mem::replace(&mut self.seen, seen);
        let still = |shard: &ShardId| {
            let then = before.get(shard);
            then.is_none_or(|then| self.seen.get(shard) == Some(then))
        };
        let resting = committees.iter().filter(|(shard, _)| still(shard));
        resting.map(|(_, replica)| Arc::clone(replica)).collect()
    }

    /// Adds what each of `committees` applied since the last time, and
    /// removes now and then what no moment to be kept needs, `now` on this
    /// node's clock. What failed goes with the next round.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or written: the first failure, once
    /// every shard was seen to.
    pub fn record(&mut self, committees: &Committees, now: SystemTime) -> Result<(), Broken> {
        self.each.retain(|shard, _| committees.contains_key(shard));
        let kept = self.kept.saturating_add(AHEAD);
        let before = now.checked_sub(kept).unwrap_or(UNIX_EPOCH);
        let mut ended = Ok(());
        // One of no height has nothing to record, and does not know its
        // space yet when the node adopted it. What one started from is read
        // from the disk, once it is there.
        let births = self.births.clone();
        let begun = |(shard, replica): &(&ShardId, &Arc<BftReplica>)| {
            replica.height() > Height::ZERO && !births.owe(**shard)
        };
        for (shard, replica) in committees.iter().filter(begun) {
            let recorded = self.line(*shard, replica).and_then(|line| {
                line.record(replica, now)?;
                line.trim(Time::of(before), now)
            });
            ended = ended.and(recorded);
        }
        let forgotten = self.forget(committees, (before, now));
        ended.and(forgotten)
    }

    /// Removes what no moment from `before` on needs of the records of the shards
    /// that the node deleted, once an hour, and then all, `now` on this node's
    /// clock. One among `committees` is yet to go.
    fn forget(
        &mut self,
        committees: &Committees,
        (before, now): (SystemTime, SystemTime),
    ) -> Result<(), Broken> {
        for removed in Removed::all(self.births.dir())? {
            let shard = removed.shard();
            let trimmed = match self.past.get(&shard) {
                Some(Past::Erased) => continue,
                Some(Past::Trimmed(at)) => Some(*at),
                None => None,
            };
            let is_over = removed.at() <= before;
            if committees.contains_key(&shard) || !is_over && is_recent(trimmed, now, TRIMMED) {
                continue;
            }
            let chronicle = Chronicle::of(self.archive.clone(), shard, removed.founded());
            let past = if is_over {
                chronicle.erase()?;
                Past::Erased
            } else {
                let _trimmed = chronicle.trim(Time::of(before), now)?;
                Past::Trimmed(now)
            };
            let _last = self.past.insert(shard, past);
        }
        Ok(())
    }

    /// The record of `shard`, whose replica here is `replica`.
    fn line(&mut self, shard: ShardId, replica: &BftReplica) -> Result<&mut Line, Broken> {
        use std::collections::btree_map::Entry;
        match self.each.entry(shard) {
            Entry::Occupied(line) => Ok(line.into_mut()),
            Entry::Vacant(place) => {
                let founded = replica.founded();
                let chronicle = Chronicle::of(self.archive.clone(), shard, founded);
                if let Some((vouchers, born)) = lineage::origin(self.births.dir(), shard)? {
                    let told = Told::new(replica.shard().space(), vouchers);
                    chronicle.begin(&told, born.as_ref())?;
                }
                Ok(place.insert(Line::resume(chronicle)?))
            }
        }
    }
}

impl Line {
    /// Goes on with what `chronicle` holds.
    fn resume(chronicle: Chronicle) -> Result<Self, Broken> {
        let state = match chronicle.states()?.pop() {
            Some(kept) => Some(State {
                kept,
                inventory: chronicle.state(kept)?,
            }),
            None => None,
        };
        let pages = chronicle.pages()?;
        let last = pages.iter().map(|page| page.last()).max();
        let after = state.as_ref().map(|state| state.kept.height());
        Ok(Self {
            height: last.max(after).unwrap_or(Height::ZERO),
            shown: Height::ZERO,
            epoch: chronicle.epochs()?.pop().unwrap_or(Epoch::FIRST),
            state,
            logged: 0,
            trimmed: None,
            chronicle,
        })
    }

    /// Adds what `replica` applied since the last time, and the state it
    /// kept last, when the record needs one.
    fn record(&mut self, replica: &BftReplica, now: SystemTime) -> Result<(), Broken> {
        for succession in replica.successions(self.epoch, usize::MAX)? {
            self.chronicle.succeed(&succession)?;
            self.epoch = succession.epoch();
        }
        while let Some(trailed) = replica.trailed(self.height, self.shown, PAGE) {
            let more = match trailed {
                Trailed::Heights(stretch) => self.write(&stretch)?,
                // Heights are lost to the record: it goes on from a state
                // the replica kept, once there is one past them.
                Trailed::Gone(_) | _ => self.keep(replica)?,
            };
            if !more {
                break;
            }
        }
        if self.is_due(now) {
            let _kept = self.keep(replica)?;
        }
        Ok(())
    }

    /// Adds `stretch`, the next heights: whether there were any.
    fn write(&mut self, stretch: &Stretch) -> Result<bool, Broken> {
        let Some((span, bytes)) = self.chronicle.write(self.height, stretch)? else {
            return Ok(false);
        };
        self.height = span.last();
        let word = stretch.words().last();
        self.shown = word.map_or(self.shown, |word| word.applied().height());
        self.logged = self.logged.saturating_add(bytes);
        Ok(true)
    }

    /// Whether playing the heights after the last state takes longer than
    /// reading another would.
    fn is_due(&self, now: SystemTime) -> bool {
        self.state.as_ref().is_none_or(|state| {
            let parts = u64::try_from(state.inventory.parts().count()).unwrap_or(u64::MAX);
            let old = Time::of(now) > state.kept.time().after(DAY);
            old || self.logged > lasting(parts)
        })
    }

    /// Adds the state `replica` kept last: whether it is a later one than
    /// the last.
    fn keep(&mut self, replica: &BftReplica) -> Result<bool, Broken> {
        let last = self.state.as_ref().map(|state| state.kept.height());
        let picture = replica.picture();
        let Some(picture) = picture.filter(|new| Some(new.state().height()) > last) else {
            return Ok(false);
        };
        let known = self.state.as_ref().map(|state| &state.inventory);
        let Some((kept, inventory)) = self.chronicle.keep(&picture, known)? else {
            // The replica kept another meanwhile: that one goes next time.
            return Ok(false);
        };
        self.height = self.height.max(kept.height());
        self.logged = 0;
        self.state = Some(State { kept, inventory });
        Ok(true)
    }

    /// Removes what no moment from `before` on needs, once an hour.
    fn trim(&mut self, before: Time, now: SystemTime) -> Result<(), Broken> {
        if !is_recent(self.trimmed, now, TRIMMED) {
            self.trimmed = Some(now);
            let _trimmed = self.chronicle.trim(before, now)?;
        }
        Ok(())
    }
}

/// How many bytes of heights a state of `parts` parts serves for: about as
/// many as it holds itself.
fn lasting(parts: u64) -> u64 {
    parts.saturating_mul(PART).max(FEW)
}

/// Has the committee of each of `resting` make a height, so that it signs
/// the time. One that cannot now ticks on the next round.
pub async fn ticked(resting: Vec<Arc<BftReplica>>) {
    let mut ticks = JoinSet::new();
    for replica in resting {
        let _ticking = ticks.spawn(async move {
            drop(tokio::time::timeout(super::EVERY, replica.tick()).await);
        });
    }
    let _done = ticks.join_all().await;
}

#[cfg(test)]
mod tests;
