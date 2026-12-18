//! Keeping a search index of each searchable shard this node holds.
//!
//! The index is each replica's own, built after it applies and outside
//! consensus. Every [`EVERY`], for each replica whose shard is searchable
//! (as its namespace's `searchable` record had it install), this node
//! takes the keys the replica changed since the last round and indexes
//! their values as they are now, with the replica's version as the index's
//! watermark. The first round, and the first after the replica's state was
//! replaced by an image or split, indexes every key afresh. A shard that is
//! no longer searchable drops its index.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oleaph_client::{Hit, Quality};
use oleaph_consensus::Replicated as _;
use oleaph_index::{Encoder, Index, IndexError};
use oleaph_judge::{CANDIDATES, Judge, Passage};
use oleaph_net::{Replica, Unsearched};
use oleaph_raft::Followed;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{AnyMedium, Keys, KvStateOn, Searchable, Version};

/// How often this node brings its indexes up to its replicas.
pub const EVERY: Duration = Duration::from_millis(500);

/// The indexes of the searchable shards this node holds, by shard.
#[derive(Debug, Clone)]
pub struct Indexes {
    encoder: Encoder,
    judge: Option<Arc<Judge>>,
    held: Arc<Mutex<BTreeMap<ShardId, Held>>>,
}

/// One shard's index, the namespace the shard is of, and how the shard
/// was searchable when last indexed.
#[derive(Debug, Clone)]
struct Held {
    namespace: NamespaceId,
    searchable: Searchable,
    index: Arc<Mutex<Index>>,
}

/// The changes a round takes from a replica: the version it applied, each
/// changed key with its value then (`None` once deleted), and whether they
/// are every key, for an index started afresh.
type Taken = (Version, Vec<(Vec<u8>, Option<Vec<u8>>)>, Followed);

impl Indexes {
    /// No index yet; each embeds with `encoder`, and `judge`, if any,
    /// judges the searches that ask for it.
    #[must_use]
    pub fn new(encoder: Encoder, judge: Option<Arc<Judge>>) -> Self {
        Self {
            encoder,
            judge,
            held: Arc::default(),
        }
    }

    /// Brings the index of each searchable shard of `replicas` (those a
    /// store holds) up to its replica, and drops those of shards that are
    /// not. Embedding is slow: run it off the node's event loop.
    ///
    /// How many shards it indexes.
    #[must_use]
    pub fn keep_up(&self, replicas: Vec<Arc<Replica>>) -> usize {
        let mut indexed = 0_usize;
        let replicas = replicas
            .into_iter()
            // One that holds no state yet is not searchable, so its index
            // is dropped, if any.
            .filter(|replica| replica.shard_id() != ShardId::META);
        for replica in replicas {
            let searchable = replica.read_local(|state| state.kv().searchable());
            if searchable == Searchable::Not {
                self.drop_index(&replica);
                continue;
            }
            if self.keep_one(&replica, searchable).is_ok() {
                indexed = indexed.saturating_add(1);
            } else {
                // Starts over on the next round, from every key.
                replica.unfollow_changes();
            }
        }
        indexed
    }

    /// The `k` passages of the namespace `namespace` that best match
    /// `query`, as each shard's index ranks them: the best `k` of each, best
    /// first by score within the shard.
    ///
    /// # Errors
    ///
    /// When an index fails on the query.
    pub fn search_here(
        &self,
        namespace: NamespaceId,
        query: &str,
        k: usize,
    ) -> Result<Vec<Hit>, IndexError> {
        let shards: Vec<Arc<Mutex<Index>>> = self
            .lock()
            .values()
            .filter(|held| held.namespace == namespace)
            .map(|held| Arc::clone(&held.index))
            .collect();
        let mut hits = Vec::new();
        for index in shards {
            hits.extend(
                index
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .search(query, k)?
                    .iter()
                    .map(found),
            );
        }
        hits.sort_by(|a, b| b.score().cmp(&a.score()).then_with(|| a.key().cmp(b.key())));
        hits.truncate(k);
        Ok(hits)
    }

    /// The index this node keeps of `shard`, if any.
    fn of(&self, shard: ShardId) -> Option<Held> {
        self.lock().get(&shard).cloned()
    }

    /// Indexes what `replica` changed since the last round, its shard being
    /// `searchable`.
    fn keep_one(&self, replica: &Replica, searchable: Searchable) -> Result<(), Unkept> {
        let shard = replica.shard_id();
        let namespace = replica.shard().namespace();
        let Some((version, changes, followed)) = replica.follow_changes(take) else {
            return Err(Unkept);
        };
        let held = {
            let mut indexes = self.lock();
            // Everything comes whenever the replica's state was replaced,
            // so the index starts over too.
            if followed == Followed::Everything {
                let _was = indexes.insert(
                    shard,
                    Held {
                        namespace,
                        searchable,
                        index: Arc::new(Mutex::new(Index::new(self.encoder.clone()))),
                    },
                );
            }
            indexes.get_mut(&shard).map(|held| {
                held.searchable = searchable;
                held.clone()
            })
        };
        // Changes with no index to take them: start over from everything.
        let held = held.ok_or(Unkept)?;
        let _applied = held
            .index
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .apply(version, changes)
            .map_err(|_| Unkept)?;
        Ok(())
    }

    /// Drops the index of `replica`'s shard, if it has one, and has the
    /// replica stop keeping its changes.
    fn drop_index(&self, replica: &Replica) {
        if self.lock().remove(&replica.shard_id()).is_some() {
            replica.unfollow_changes();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<ShardId, Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A round left a shard's index as it was: the replica's state could not
/// be read, or the index could not take the changes.
#[derive(Debug)]
struct Unkept;

/// What a round takes from a replica's state, given what changed: every
/// key, or the changed keys with their values now. `None` when the state's
/// medium fails.
fn take(state: &oleaph_shard::ShardStateOn<AnyMedium>, followed: Followed) -> Option<Taken> {
    let kv = state.kv();
    let changes = match &followed {
        Followed::Keys(keys) => keys
            .iter()
            .map(|key| value(kv, key).map(|value| (key.clone(), value)))
            .collect::<Result<Vec<_>, _>>()
            .ok()?,
        Followed::Everything | _ => kv
            .iter()
            .map(|entry| {
                entry
                    .ok()
                    .map(|(key, value)| (key.into_owned(), Some(value.into_owned())))
            })
            .collect::<Option<Vec<_>>>()?,
    };
    Some((kv.version(), changes, followed))
}

/// The value of `key` now, if it holds one.
fn value(
    kv: &KvStateOn<AnyMedium>,
    key: &[u8],
) -> Result<Option<Vec<u8>>, <AnyMedium as Keys>::Error> {
    Ok(kv.get(key)?.map(std::borrow::Cow::into_owned))
}

/// A client's search of one shard, from the index this node keeps of it.
/// An index that fails on the query answers as none would: the client
/// hears that this node cannot search the shard. A judged search has
/// this node's judge order the index's best [`CANDIDATES`]; it fails on a
/// node that runs none, or when the judge does, as the client asked for
/// what the index alone does not give.
impl oleaph_net::Searching for Indexes {
    fn search(
        &self,
        shard: ShardId,
        search: &oleaph_client::Search,
    ) -> Result<Vec<Hit>, Unsearched> {
        let held = self.of(shard).ok_or(Unsearched::Unindexed)?;
        let most = usize::from(search.most());
        // A search that does not say how to rank is ranked as its
        // namespace declares.
        let quality = match (search.quality(), held.searchable) {
            (Quality::Declared, Searchable::Judged) => Quality::Judged,
            (quality, _) => quality,
        };
        let judge = match quality {
            Quality::Judged => Some(
                self.judge
                    .as_ref()
                    .ok_or_else(|| Unsearched::Failed("this node runs no judge".to_owned()))?,
            ),
            Quality::Fast | Quality::Declared | _ => None,
        };
        let read = judge.map_or(most, |_| most.max(CANDIDATES));
        let hits: Vec<Hit> = held
            .index
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .search(search.query(), read)
            .map_err(|_| Unsearched::Unindexed)?
            .iter()
            .map(found)
            .collect();
        let Some(judge) = judge else {
            return Ok(hits);
        };
        let passages: Vec<Passage<'_>> = hits
            .iter()
            .map(|hit| Passage::new(None, hit.text()))
            .collect();
        let judged = tokio::runtime::Handle::current()
            .block_on(judge.judged(search.query(), &passages))
            .map_err(|error| Unsearched::Failed(format!("the judge: {error}")))?;
        Ok(judged
            .iter()
            .take(most)
            .filter_map(|judged| {
                let hit = hits.get(judged.place)?;
                Some(Hit::new(
                    hit.key().to_vec(),
                    hit.passage(),
                    hit.text().to_owned(),
                    u64::from(judged.score),
                ))
            })
            .collect())
    }
}

/// `hit` as a client hears of it.
fn found(hit: &oleaph_index::Hit) -> Hit {
    Hit::new(
        hit.key().to_vec(),
        hit.passage(),
        hit.text().to_owned(),
        u64::from(hit.score()),
    )
}

/// `hit` on one line, as the console and a client show it: the
/// document's key, the passage's number and its text, its whitespace
/// folded.
#[must_use]
pub fn line(hit: &Hit) -> String {
    let text: Vec<&str> = hit.text().split_whitespace().collect();
    format!(
        "{} #{} {}",
        String::from_utf8_lossy(hit.key()),
        hit.passage(),
        text.join(" ")
    )
}
