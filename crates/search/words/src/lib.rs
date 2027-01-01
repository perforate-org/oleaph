//! The indexes of the texts and vectors that nodes of a graph have.
//!
//! A space declares them (`CREATE TEXT INDEX`, `CREATE VECTOR INDEX`), and whoever
//! writes a node leaves an entry beside it for each that has a text or a vector of
//! it ([`Worded`](oleaph_data::Worded)), which says how the index
//! [reads](oleaph_data::Reading) that. What is made of them is not in the
//! shard's state: each node of the cluster makes it for the replicas it holds,
//! after they applied, and outside consensus. There is one
//! [`Index`](oleaph_index::Index) for each declared index in each shard, so what it counts, how many texts have
//! a word and how long they are, is that of the texts of one index in one
//! shard.
//!
//! One that goes by what texts mean has the model of the node embed them, which
//! takes long ([`Words::embed`]): a text is found once that is done.
//!
//! [`Words::keep_up`] has them follow what the replicas change, and
//! [`Words::score`] tells how well they go with a topic as of a moment, once it took
//! what the replica applied until then. Of words and vectors, that is a function
//! of what the shard held at the moment, to the bit: it does not depend on
//! when the replica applied what, nor on which rounds took it. So the members of
//! a committee tell the same, and a client that hears it from enough of them
//! can believe it.
//!
//! What they hold is saved in the directory
//! `<dir>/<space>/<shard>/<index>`, where a node that starts again finds
//! it. The first round then compares each text with what is saved.

mod kept;
mod model;
mod past;
mod read;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::Wording;
use oleaph_feed::Followable;
use oleaph_index::{Embedded, Encoder};
use oleaph_net::{Scoring, Told};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::Deadline;
use parking_lot::Mutex;

use self::kept::{Kept, Unscored};
use self::model::Model;

/// The indexes of texts and vectors that this node keeps, by the shard
/// that holds the nodes that have them.
#[derive(Debug, Clone)]
pub struct Words {
    /// Where they are saved.
    dir: PathBuf,
    model: Arc<Model>,
    held: Arc<Mutex<BTreeMap<ShardId, Arc<Kept>>>>,
}

impl Words {
    /// None yet; they are saved under `dir`, and `encoder` has the model that says
    /// what texts mean, if the node has one.
    #[must_use]
    pub fn new(dir: PathBuf, encoder: Encoder) -> Self {
        Self {
            dir,
            model: Arc::new(Model::new(encoder)),
            held: Arc::default(),
        }
    }

    /// Has the indexes follow what `replicas`, those that this node holds,
    /// changed, and drops those of other shards. It may read every text: run it
    /// off the node's event loop.
    pub fn keep_up(&self, replicas: &[Arc<dyn Followable>]) {
        let shards: Vec<_> = replicas.iter().map(|replica| replica.of()).collect();
        let here: BTreeSet<_> = shards.iter().map(Shard::id).collect();
        self.drop_others(&here);
        for (replica, shard) in replicas.iter().zip(&shards) {
            if shard.id() != ShardId::META {
                // One that cannot be read now is tried again on the next round.
                let _kept = self.of(shard).keep_up(replica.as_ref());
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

    /// Embeds some of the texts that are still to be, of each index that goes by
    /// what they mean. It takes as long as the model does: run it beside the
    /// rounds.
    pub fn embed(&self) -> Embedded {
        let mut embedded = Embedded::All;
        for kept in self.all() {
            if kept.embed() == Embedded::Some {
                embedded = Embedded::Some;
            }
        }
        embedded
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

    /// What is kept of `shard`.
    fn of(&self, shard: &Shard) -> Arc<Kept> {
        let (shard, space) = (shard.id(), shard.space());
        let kept = || {
            Arc::new(Kept::new(
                self.dir_of(space, shard),
                Arc::clone(&self.model),
            ))
        };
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
    fn score(
        &self,
        replica: &dyn Followable,
        wording: &Wording,
        pledged: Deadline,
    ) -> Result<Told, String> {
        match self.of(&replica.of()).score(replica, wording, pledged) {
            Err(Unscored::Unbuilt) => Ok(Told::Unread),
            Err(Unscored::Unsettled(why, held)) => Ok(Told::Unsettled { why, held }),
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
