//! What the shards of a space saw of a version on its way: whom it failed and
//! whom the one before, and how many people each shard gives it to.
//!
//! ```text
//! seen/<space u32 BE><app>  bytes as [`Seen::encode`] says
//! ```
//!
//! Every replica tells whom it failed, as each answers requests, and the
//! leader of a shard also the share of the people that the shard goes by. The
//! meta shard adds up what they tell, so whoever leads it next knows as much.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_rollout::{Evidence, Tally};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{AppName, Candidate, Failing, Others, Share, Told};

use crate::Result;

/// What the key of a record begins with.
const SEEN: &[u8] = b"seen/";

/// What a replica saw of a version of an app on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    space: SpaceId,
    app: AppName,
    failing: Failing,
    others: Others,
    /// The shard, and the share of the people that it goes by.
    at: Option<(ShardId, Share)>,
}

impl Sighting {
    /// What a replica of a shard of the space saw of `candidate` of the app, by
    /// what it `told` of the app.
    #[must_use]
    pub fn new((space, app): (SpaceId, AppName), candidate: &Candidate, told: &Told) -> Self {
        let turn = candidate.cohort().turn();
        // Until this one fails anybody, those of the one before are told.
        let failing = told.failing().filter(|failing| failing.turn() == turn);
        Self {
            space,
            app,
            others: failing.map_or(Others::AsBefore, |_| told.others()),
            failing: failing.cloned().unwrap_or_else(|| Failing::new(turn)),
            at: None,
        }
    }

    /// The same, as the leader of the shard `led` tells it, which goes by
    /// `share`.
    #[must_use]
    pub fn leading(self, led: ShardId, share: Share) -> Self {
        Self {
            at: Some((led, share)),
            ..self
        }
    }

    /// The space and the app.
    #[must_use]
    pub const fn of(&self) -> (SpaceId, &AppName) {
        (self.space, &self.app)
    }

    /// Which version it is of, by its turn.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.failing.turn()
    }

    /// Appends `space u32 | bytes(app) | failing | others | 0`, or `1 | shard
    /// u64 | share` instead of the `0`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        put_bytes(out, self.app.as_str().as_bytes())?;
        self.failing.encode(out);
        self.others.encode(out);
        match self.at {
            None => out.push(0),
            Some((led, share)) => {
                out.push(1);
                out.extend_from_slice(&led.get().to_le_bytes());
                share.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Sighting::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            space: SpaceId::new(reader.read()?),
            app: crate::apps::spelled(reader.bytes()?)?,
            failing: Failing::decode(reader)?,
            others: Others::decode(reader)?,
            at: match reader.read::<u8>()? {
                0 => None,
                1 => Some((ShardId::new(reader.read()?), Share::decode(reader)?)),
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

/// What was seen of a version by all who told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    failing: Failing,
    others: Others,
    /// The share of the people that each shard goes by.
    at: BTreeMap<ShardId, Share>,
}

impl Seen {
    /// Nothing yet, of the version of `turn`.
    const fn new(turn: u64) -> Self {
        Self {
            failing: Failing::new(turn),
            others: Others::AsBefore,
            at: BTreeMap::new(),
        }
    }

    /// Adds what one more replica saw.
    pub(super) fn join(&mut self, sighting: &Sighting) {
        self.failing.join(&sighting.failing);
        self.others = self.others.max(sighting.others);
        if let Some((shard, share)) = sighting.at {
            // What a leader told before another took over may come later, and a
            // shard goes by no smaller share again.
            let had = self.at.entry(shard).or_insert(share);
            *had = (*had).max(share);
        }
    }

    /// Whom each version failed.
    pub(super) fn tally(&self) -> Tally {
        Tally::of(&self.failing)
    }

    /// How those fare who do not get it.
    pub(super) const fn others(&self) -> Others {
        self.others
    }

    /// Whether it fails so many that nobody is to get it.
    pub(super) fn is_failing(&self) -> bool {
        Evidence::of(&self.failing).is_enough()
    }

    /// Whether each of `shards`, of which there are some, goes by `share`.
    pub(super) fn is_everywhere(&self, shards: &BTreeSet<ShardId>, share: Share) -> bool {
        let goes = |shard| self.at.get(shard) == Some(&share);
        !shards.is_empty() && shards.iter().all(goes)
    }

    /// Appends `failing | others | (shard u64 | share)*`.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.failing.encode(&mut out);
        self.others.encode(&mut out);
        for (shard, share) in &self.at {
            out.extend_from_slice(&shard.get().to_le_bytes());
            share.encode(&mut out);
        }
        out
    }

    /// Reads what [`Seen::encode`] wrote.
    fn decode(record: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(record);
        let (failing, others) = (Failing::decode(&mut reader)?, Others::decode(&mut reader)?);
        let mut at = BTreeMap::new();
        while reader.remaining() > 0 {
            let shard = ShardId::new(reader.read()?);
            let _new = at.insert(shard, Share::decode(&mut reader)?);
        }
        Ok(Self {
            failing,
            others,
            at,
        })
    }
}

/// What was seen of the version of `turn` of an app, as `txn` reads it.
pub(super) fn seen(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    turn: u64,
) -> Result<Seen> {
    let record = txn.get(&seen_key(space, app))?;
    let seen = record.map(|record| Seen::decode(&record)).transpose()?;
    let seen = seen.filter(|seen| seen.failing.turn() == turn);
    Ok(seen.unwrap_or_else(|| Seen::new(turn)))
}

/// Records in `txn` what was `seen` of a version of an app.
pub(super) fn put(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName), seen: &Seen) {
    txn.put(seen_key(space, app), seen.encode());
}

/// Forgets what was seen of a version of `app` on its way.
pub(super) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) {
    txn.delete(seen_key(space, app));
}

fn seen_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    crate::apps::named_key(SEEN, space, app)
}
