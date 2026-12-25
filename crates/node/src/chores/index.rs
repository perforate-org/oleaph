//! Keeping a search index of each searchable shard this node holds.
//!
//! The index is each replica's own, built after it applies and outside
//! consensus. Every [`EVERY`], for each replica whose shard is searchable
//! (as its namespace's `searchable` record had it install), this node
//! takes the keys the replica changed since the last round and indexes
//! their values as they are now, with the replica's version as the index's
//! watermark. The first round, and the first after the replica's state was
//! replaced by an image or split, compares every key with what the index
//! holds, and indexes those that differ. A shard that is
//! no longer searchable drops its index.
//!
//! Each round leaves a part in the index. Merging them takes long on a large
//! index, so it goes on beside the rounds ([`Indexes::tidy`]), and searches
//! wait for neither.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oleaph_client::Hit;
use oleaph_consensus::Replicated as _;
use oleaph_index::{Encoder, Index, IndexError};
use oleaph_net::{Replica, Unsearched};
use oleaph_raft::Followed;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{AnyMedium, Keys, Searchable, Version};

/// How often this node brings its indexes up to its replicas.
pub const EVERY: Duration = Duration::from_millis(500);

/// The indexes of the searchable shards this node holds, by shard.
#[derive(Debug, Clone)]
pub struct Indexes {
    encoder: Encoder,
    held: Arc<Mutex<BTreeMap<ShardId, Held>>>,
}

/// One shard's index, and the namespace the shard is of.
#[derive(Debug, Clone)]
struct Held {
    namespace: NamespaceId,
    index: Arc<Index>,
}

/// The changes a round takes from a replica: the version it applied, each
/// changed key with its value then (`None` once deleted), and whether they
/// are every key, for an index to settle on.
type Taken = (Version, Vec<(Vec<u8>, Option<Vec<u8>>)>, Followed);

impl Indexes {
    /// No index yet; each embeds with `encoder`.
    #[must_use]
    pub fn new(encoder: Encoder) -> Self {
        Self {
            encoder,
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
            if replica.read_local(|state| state.kv().searchable()) == Searchable::Not {
                self.drop_index(&replica);
                continue;
            }
            if self.keep_one(&replica).is_ok() {
                indexed = indexed.saturating_add(1);
            } else {
                // Starts over on the next round, from every key.
                replica.unfollow_changes();
            }
        }
        indexed
    }

    /// Merges the parts that rounds left in the indexes. Slow on a large
    /// index: run it off the node's event loop, beside the rounds.
    ///
    /// How many indexes are tidy; one that failed to merge is tried again
    /// the next time, and answers searches as before.
    #[must_use]
    pub fn tidy(&self) -> usize {
        let indexes: Vec<Arc<Index>> = self
            .lock()
            .values()
            .map(|held| Arc::clone(&held.index))
            .collect();
        indexes.iter().filter(|index| index.tidy().is_ok()).count()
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
        let shards: Vec<Arc<Index>> = self
            .lock()
            .values()
            .filter(|held| held.namespace == namespace)
            .map(|held| Arc::clone(&held.index))
            .collect();
        let mut hits = Vec::new();
        for index in shards {
            hits.extend(index.search(query, k)?.iter().map(found));
        }
        hits.sort_by(|a, b| b.score().cmp(&a.score()).then_with(|| a.key().cmp(b.key())));
        hits.truncate(k);
        Ok(hits)
    }

    /// The index this node keeps of `shard`, if any.
    fn of(&self, shard: ShardId) -> Option<Arc<Index>> {
        self.lock().get(&shard).map(|held| Arc::clone(&held.index))
    }

    /// Indexes what `replica` changed since the last round.
    fn keep_one(&self, replica: &Replica) -> Result<(), Unkept> {
        let shard = replica.shard_id();
        let namespace = replica.shard().namespace();
        let Some((version, changes, followed)) = replica.follow_changes(take) else {
            return Err(Unkept);
        };
        if followed == Followed::Everything {
            let index = self.begin(shard, namespace);
            let documents = changes
                .into_iter()
                .filter_map(|(key, value)| Some((key, value?)));
            return index.settle(version, documents).map_err(|_| Unkept);
        }
        // Changes with no index to take them: start over from everything.
        let index = self.of(shard).ok_or(Unkept)?;
        let _applied = index.apply(version, changes).map_err(|_| Unkept)?;
        Ok(())
    }

    /// The index to settle on every key of `shard`: the one it has, or an
    /// empty one when it has none of `namespace`.
    fn begin(&self, shard: ShardId, namespace: NamespaceId) -> Arc<Index> {
        let mut indexes = self.lock();
        let held = indexes
            .remove(&shard)
            .filter(|held| held.namespace == namespace)
            .unwrap_or_else(|| Held {
                namespace,
                index: Arc::new(Index::new(self.encoder.clone())),
            });
        let index = Arc::clone(&held.index);
        let _none = indexes.insert(shard, held);
        index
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
/// key, or the changed keys with their values now. A key the shard does not
/// hold has none here, though the state may keep it on its way between two
/// shards. `None` when the state's medium fails.
fn take(state: &oleaph_shard::ShardStateOn<AnyMedium>, followed: Followed) -> Option<Taken> {
    let (kv, held) = (state.kv(), state.shard().keys());
    let changes = match &followed {
        Followed::Keys(keys) => keys
            .iter()
            .map(|key| {
                let value = if held.contains(key) {
                    kv.get(key)?.map(Cow::into_owned)
                } else {
                    None
                };
                Ok((key.clone(), value))
            })
            .collect::<Result<Vec<_>, <AnyMedium as Keys>::Error>>()
            .ok()?,
        Followed::Everything | _ => kv
            .iter()
            .filter(|entry| entry.as_ref().map_or(true, |(key, _)| held.contains(key)))
            .map(|entry| {
                entry
                    .ok()
                    .map(|(key, value)| (key.into_owned(), Some(value.into_owned())))
            })
            .collect::<Option<Vec<_>>>()?,
    };
    Some((kv.version(), changes, followed))
}

/// A client's search of one shard, from the index this node keeps of it.
/// An index that fails on the query answers as none would: the client
/// hears that this node cannot search the shard.
impl oleaph_net::Searching for Indexes {
    fn search(
        &self,
        shard: ShardId,
        search: &oleaph_client::Search,
    ) -> Result<Vec<Hit>, Unsearched> {
        let index = self.of(shard).ok_or(Unsearched::Unindexed)?;
        let hits = index
            .search(search.query(), usize::from(search.most()))
            .map_err(|_| Unsearched::Unindexed)?;
        Ok(hits.iter().map(found).collect())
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

#[cfg(test)]
mod tests {
    use oleaph_raft::Followed;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardStateOn};
    use oleaph_storage::{AnyMedium, Command, End, KvStateOn, Outcome, Span, Version, WriteBatch};

    use super::take;

    /// A shard of the keys before `m`, whose state keeps `a` and, on its way
    /// between two shards, `z`.
    fn state() -> ShardStateOn<AnyMedium> {
        let mut kv = KvStateOn::<AnyMedium>::default();
        let batch = WriteBatch::new().put("a", "1").put("z", "2");
        let applied = kv.apply(Version::new(1), Command::Kv(batch));
        assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::new(1));
        ShardStateOn::new(shard, kv)
    }

    #[test]
    fn a_key_the_shard_does_not_hold_has_no_value_to_index() {
        let keys = ["a", "b", "z"].map(|key| key.as_bytes().to_vec());
        let (at, changes, _) = take(&state(), Followed::Keys(keys.to_vec())).unwrap();
        assert_eq!(at, Version::new(1));
        let [a, b, z] = keys;
        let one = b"1".to_vec();
        assert_eq!(
            changes,
            [(a.clone(), Some(one.clone())), (b, None), (z, None)]
        );
        let (_, everything, _) = take(&state(), Followed::Everything).unwrap();
        assert_eq!(everything, [(a, Some(one))], "of every key");
    }
}
