//! The indexes of the words of texts that nodes of a graph have.
//!
//! A space declares them (`CREATE TEXT INDEX`), and whoever writes a node
//! leaves an entry beside it for each that has a text of it
//! ([`Worded`](oleaph_data::Worded)). What is made of the words is not in the
//! shard's state: each node of the cluster makes it for the replicas it holds,
//! after they applied, and outside consensus. There is one
//! [`Index`](oleaph_index::Index) for each declared index in each shard, so what it counts, how many texts have
//! a word and how long they are, is that of the texts of one index in one
//! shard.
//!
//! [`Words::keep_up`] has them follow what the replicas change, and
//! [`Words::score`] tells how well texts go with words, once it took what
//! the replica applied until then. What they hold is saved in the directory
//! `<dir>/<space>/<shard>/<index>`, where a node that starts again finds
//! it. The first round then compares each text with what is saved.

mod kept;
mod read;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::Wording;
use oleaph_consensus::Replicated as _;
use oleaph_net::{Replica, Scoring, Told};
use oleaph_shard::{ShardId, SpaceId};
use parking_lot::Mutex;

use self::kept::{Kept, Unscored};

/// The indexes of the words of texts that this node keeps, by the shard
/// that holds the nodes that have them.
#[derive(Debug, Clone)]
pub struct Words {
    /// Where they are saved.
    dir: PathBuf,
    held: Arc<Mutex<BTreeMap<ShardId, Arc<Kept>>>>,
}

impl Words {
    /// None yet; they are saved under `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            held: Arc::default(),
        }
    }

    /// Has the indexes follow what `replicas`, those that this node holds,
    /// changed, and drops those of other shards. It may read every text: run it
    /// off the node's event loop.
    pub fn keep_up(&self, replicas: &[Arc<Replica>]) {
        let here: BTreeSet<_> = replicas.iter().map(|replica| replica.shard_id()).collect();
        self.drop_others(&here);
        for replica in replicas {
            if replica.shard_id() != ShardId::META {
                // One that cannot be read now is tried again on the next round.
                let _kept = self.of(replica).keep_up(replica);
            }
        }
    }

    /// Merges what the rounds left behind in the indexes. It takes long where
    /// there is much: run it beside the rounds.
    pub fn tidy(&self) {
        for kept in self.all() {
            kept.tidy();
        }
    }

    /// Saves the indexes. One that could not be is as it was last saved.
    pub fn save(&self) {
        for kept in self.all() {
            kept.save();
        }
    }

    fn all(&self) -> Vec<Arc<Kept>> {
        self.held.lock().values().cloned().collect()
    }

    /// What is kept of the shard of `replica`.
    fn of(&self, replica: &Replica) -> Arc<Kept> {
        let (shard, space) = (replica.shard_id(), replica.shard().space());
        let kept = || Arc::new(Kept::new(self.dir_of(space, shard)));
        Arc::clone(self.held.lock().entry(shard).or_insert_with(kept))
    }

    /// Drops what is held or saved of shards that are not `here`.
    fn drop_others(&self, here: &BTreeSet<ShardId>) {
        self.held.lock().retain(|shard, _| here.contains(shard));
        for dir in saved(&self.dir).unwrap_or_default() {
            let shard = dir.file_name().and_then(|name| name.to_str()?.parse().ok());
            if shard.is_some_and(|shard| !here.contains(&ShardId::new(shard))) {
                // Tried again on the next round.
                drop(fs::remove_dir_all(dir));
            }
        }
    }

    /// Where the indexes of `shard`, of `space`, are saved.
    fn dir_of(&self, space: SpaceId, shard: ShardId) -> PathBuf {
        self.dir
            .join(space.get().to_string())
            .join(shard.get().to_string())
    }
}

impl Scoring for Words {
    fn score(&self, replica: &Replica, wording: &Wording) -> Result<Told, String> {
        match self.of(replica).score(replica, wording) {
            Err(Unscored::Unbuilt) => Ok(Told::Unread),
            told => told.map_err(|failed| failed.to_string()),
        }
    }
}

/// The directories of the shards that have something saved under `dir`.
fn saved(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut shards = Vec::new();
    for space in fs::read_dir(dir)? {
        for shard in fs::read_dir(space?.path())? {
            shards.push(shard?.path());
        }
    }
    Ok(shards)
}
