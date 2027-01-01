//! Keeping a search index of each searchable shard this node holds.
//!
//! The index is each replica's own, built after it applies and outside
//! consensus. Every [`EVERY`], for each replica whose shard is searchable
//! (as its space's `searchable` record had it install), this node
//! takes the keys the replica changed since the last round and indexes
//! their values as they are now, with the replica's version as the index's
//! watermark. The first round, and the first after the replica's state was
//! replaced by an image or split, compares every key with what the index
//! holds, and indexes those that differ. A shard that is
//! no longer searchable drops its index.
//!
//! The graph is not indexed: its records are values too, but a search does
//! not know who may see what of them. The indexes that a graph's own catalog
//! has of its texts and vectors are kept apart ([`Words`]), and answer its
//! queries, in the same rounds.
//!
//! Each round leaves a part in the index, whose passages are found by their
//! words. Embedding them, for searches to find them by meaning, and merging
//! the parts take long, so both go on beside the rounds ([`Tidying`]), and
//! searches wait for none of it.
//!
//! What the indexes hold is saved every minute and as the node stops,
//! each in the directory `<dir>/index/<space>/<shard>`. A node that
//! starts again opens them, and the first round makes up for what changed
//! since. A shard this node no longer holds, or that is no longer
//! searchable, loses its directory too.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use oleaph_client::{Depth, Hit};
use oleaph_consensus::Replicated as _;
use oleaph_feed::Followable;
use oleaph_index::{Embedded, Encoder, Index, IndexError, Reader};
use oleaph_net::{Replica, Unsearched};
use oleaph_raft::{Followed, Following};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{AnyMedium, Keys, Searchable, Searched, Version, group};
use oleaph_words::Words;
use tokio::task::{JoinHandle, spawn_blocking};

/// How often this node brings its indexes up to its replicas.
pub const EVERY: Duration = Duration::from_millis(500);

/// How often this node saves its indexes: what a node that crashed has to
/// index again.
const SAVE_EVERY: Duration = Duration::from_secs(60);

/// The indexes of the searchable shards this node holds, by shard.
#[derive(Debug, Clone)]
pub struct Indexes {
    encoder: Encoder,
    /// What reads the best of what a reranked search finds, if anything.
    reader: Option<Arc<Reader>>,
    /// Where each index is saved, by space and shard.
    dir: PathBuf,
    held: Arc<Mutex<BTreeMap<ShardId, Held>>>,
    /// Those of the words of the texts that nodes of graphs have.
    words: Words,
    /// By shard, what is held while its index takes what its replica
    /// changed: the changes come once each, and in order.
    turns: Arc<Mutex<BTreeMap<ShardId, Arc<Mutex<()>>>>>,
}

/// One shard's index, and the space the shard is of.
#[derive(Debug, Clone)]
struct Held {
    space: SpaceId,
    index: Arc<Index>,
}

/// The changes a round takes from a replica: the version it applied, each
/// changed key with its value then (`None` once deleted), and whether they
/// are every key, for an index to settle on.
type Taken = (Version, Vec<(Vec<u8>, Option<Vec<u8>>)>, Followed);

impl Indexes {
    /// No index yet; each embeds with `encoder` and is saved under `dir`. They
    /// keep up with the replicas beside `words`.
    #[must_use]
    pub fn new(encoder: Encoder, dir: PathBuf, words: Words) -> Self {
        Self {
            encoder,
            reader: None,
            dir,
            held: Arc::default(),
            words,
            turns: Arc::default(),
        }
    }

    /// The same indexes, where `reader` reads the best of what a reranked
    /// search finds.
    #[must_use]
    pub fn read_by(self, reader: Reader) -> Self {
        Self {
            reader: Some(Arc::new(reader)),
            ..self
        }
    }

    /// Brings the index of each searchable shard of `replicas` (those a
    /// store holds) up to its replica, and drops those of shards that are
    /// not, or that it no longer holds. The indexes that graphs declare follow
    /// the replicas of `committees` too. A round may read every key: run it off
    /// the node's event loop.
    ///
    /// How many shards it indexes.
    #[must_use]
    pub fn keep_up(
        &self,
        replicas: Vec<Arc<Replica>>,
        committees: impl IntoIterator<Item = Arc<dyn Followable>>,
    ) -> usize {
        let mut indexed = 0_usize;
        let here: BTreeSet<ShardId> = replicas.iter().map(|replica| replica.shard_id()).collect();
        self.drop_others(&here);
        let followed = replicas.iter().map(|replica| {
            let replica: Arc<dyn Followable> = Arc::<Replica>::clone(replica);
            replica
        });
        let followed: Vec<_> = followed.chain(committees).collect();
        self.words.keep_up(&followed);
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
            if self.catch_up(&replica, Version::new(u64::MAX)).is_ok() {
                indexed = indexed.saturating_add(1);
            }
        }
        indexed
    }

    /// Has the index of `replica`'s shard, which is searchable, hold what the
    /// replica held at `until`, or holds now if that is less. It may read
    /// every key: run it off the node's event loop.
    ///
    /// # Errors
    ///
    /// When the replica's state could not be read or the index could not take
    /// it: the next call starts over, from every key.
    pub fn catch_up(&self, replica: &Replica, until: Version) -> Result<(), Unkept> {
        let turn = Arc::clone(
            self.turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(replica.shard_id())
                .or_default(),
        );
        let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
        let index = self.of(replica.shard_id());
        if index.is_some_and(|index| index.watermark() >= until) {
            return Ok(());
        }
        self.keep_one(replica)
            .inspect_err(|_| replica.unfollow_changes(Following::Keys))
    }

    /// Merges the parts that rounds left in the indexes. Slow on a large
    /// index: run it off the node's event loop, beside the rounds.
    ///
    /// One that failed to merge is tried again the next time, and answers
    /// searches as before; a damaged one is dropped, to be made again.
    pub fn tidy(&self) {
        let _tidied = self.each(Index::tidy);
        self.words.tidy();
    }

    /// Saves the indexes. Off the node's event loop too. One that could not
    /// be is as it was last saved, and is tried again the next time.
    pub fn save(&self) {
        let _saved = self.each(Index::save);
        self.words.save();
    }

    /// Embeds some passages of each index that has any left to embed. Off
    /// the node's event loop too: it takes as long as the model does.
    pub fn embed(&self) -> Embedded {
        // An index that failed is tried again on the next round.
        let is_left = self.each(Index::embed).contains(&Embedded::Some);
        match self.words.embed() {
            Embedded::All if !is_left => Embedded::All,
            Embedded::All | Embedded::Some => Embedded::Some,
        }
    }

    /// Does `work` on each index, and drops those it finds damaged: what it
    /// came to on those it did not fail on.
    fn each<T>(&self, work: impl Fn(&Index) -> Result<T, IndexError>) -> Vec<T> {
        let indexes: Vec<Arc<Index>> = self
            .lock()
            .values()
            .map(|held| Arc::clone(&held.index))
            .collect();
        indexes
            .iter()
            .filter_map(|index| self.mended(index, work(index)).ok())
            .collect()
    }

    /// `worked`, what became of work on `index`. An index
    /// found damaged is dropped: the next round begins it anew.
    fn mended<T>(&self, index: &Arc<Index>, worked: Result<T, IndexError>) -> Result<T, Unkept> {
        worked.map_err(|error| {
            if error.is_damage() {
                self.lock()
                    .retain(|_, held| !Arc::ptr_eq(&held.index, index));
                // What is left is damaged too, and opens as such.
                drop(index.remove());
            }
            Unkept
        })
    }

    /// The `k` passages of the space `space` that best match
    /// `query`, as each shard's index ranks them: the best `k` of each, best
    /// first by score within the shard.
    ///
    /// # Errors
    ///
    /// When an index fails on the query.
    pub fn search_here(
        &self,
        space: SpaceId,
        query: &str,
        k: usize,
    ) -> Result<Vec<Hit>, IndexError> {
        let mut hits = Vec::new();
        for index in self.of_space(space) {
            hits.extend(index.search(query, k)?.iter().map(Hit::from));
        }
        hits.sort_by(|a, b| b.score().cmp(&a.score()).then_with(|| a.key().cmp(b.key())));
        hits.truncate(k);
        Ok(hits)
    }

    /// The documents of the space `space`, whose shards this node
    /// holds, that `query` asks for. Where the node has a model that reads
    /// what is found, it ranks the best.
    ///
    /// # Errors
    ///
    /// When an index or the model fails on the query.
    pub fn find_here(
        &self,
        space: SpaceId,
        query: &oleaph_index::Query,
    ) -> Result<oleaph_index::Found, IndexError> {
        let indexes = self.of_space(space);
        Index::find_in(
            indexes.iter().map(Arc::as_ref),
            query,
            self.reader.as_deref(),
        )
    }

    /// The indexes of the shards of `space` that this node holds.
    fn of_space(&self, space: SpaceId) -> Vec<Arc<Index>> {
        let held = self.lock();
        held.values()
            .filter(|held| held.space == space)
            .map(|held| Arc::clone(&held.index))
            .collect()
    }

    /// The index this node keeps of `shard`, if any.
    fn of(&self, shard: ShardId) -> Option<Arc<Index>> {
        self.lock().get(&shard).map(|held| Arc::clone(&held.index))
    }

    /// Indexes what `replica` changed since the last round.
    fn keep_one(&self, replica: &Replica) -> Result<(), Unkept> {
        let shard = replica.shard_id();
        let space = replica.shard().space();
        let Some((version, changes, followed)) = replica.follow_changes(Following::Keys, take)
        else {
            return Err(Unkept);
        };
        if followed == Followed::Everything {
            let index = self.begin(shard, space);
            let documents = changes
                .into_iter()
                .filter_map(|(key, value)| Some((key, value?)));
            return self.mended(&index, index.settle(version, documents));
        }
        // Changes with no index to take them: start over from everything.
        let index = self.of(shard).ok_or(Unkept)?;
        self.mended(&index, index.apply(version, changes)).map(drop)
    }

    /// The index to settle on every key of `shard`: the one it has, or the
    /// one saved of it, or an empty one.
    fn begin(&self, shard: ShardId, space: SpaceId) -> Arc<Index> {
        if let Some(held) = self.lock().get(&shard)
            && held.space == space
        {
            return Arc::clone(&held.index);
        }
        // Opening reads the files whole, while searches of others go on.
        let index = Index::open(self.encoder.clone(), &self.dir_of(space, shard))
            // It is made again each time the node starts, then.
            .unwrap_or_else(|_| Index::new(self.encoder.clone()));
        let index = Arc::new(index);
        let held = Held {
            space,
            index: Arc::clone(&index),
        };
        let was = self.lock().insert(shard, held);
        if let Some(was) = was {
            drop(was.index.remove());
        }
        index
    }

    /// Drops the index of `replica`'s shard, if it has one, and has the
    /// replica stop keeping its changes.
    fn drop_index(&self, replica: &Replica) {
        let shard = replica.shard_id();
        let held = self.lock().remove(&shard);
        if let Some(held) = held {
            replica.unfollow_changes(Following::Keys);
            drop(held.index.remove());
        }
        let dir = self.dir_of(replica.shard().space(), shard);
        remove_saved(&dir, || replica.read_local(|state| state.kv().version()));
    }

    /// Drops the indexes, held or saved, of shards that are not `here`.
    fn drop_others(&self, here: &BTreeSet<ShardId>) {
        let mut gone = Vec::new();
        self.lock().retain(|shard, held| {
            let is_here = here.contains(shard);
            if !is_here {
                gone.push(held.clone());
            }
            is_here
        });
        for held in gone {
            drop(held.index.remove());
        }
        for dir in saved(&self.dir).unwrap_or_default() {
            let shard = dir.file_name().and_then(|name| name.to_str()?.parse().ok());
            if shard.is_some_and(|shard| !here.contains(&ShardId::new(shard))) {
                // Tried again on the next round.
                drop(fs::remove_dir_all(dir));
            }
        }
    }

    /// Where the index of `shard`, of `space`, is saved.
    fn dir_of(&self, space: SpaceId, shard: ShardId) -> PathBuf {
        self.dir
            .join(space.get().to_string())
            .join(shard.get().to_string())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<ShardId, Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Removes the index saved in `dir` before this node started, of a replica
/// that is now `at` a version and not searchable there. One that is not back
/// where it was then may still learn that it is searchable.
fn remove_saved(dir: &Path, at: impl FnOnce() -> Version) {
    if Index::saved_at(dir).is_some_and(|saved| saved <= at()) {
        // Tried again on the next round.
        drop(fs::remove_dir_all(dir));
    }
}

/// The directories of the indexes saved under `dir`.
fn saved(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut indexes = Vec::new();
    for space in fs::read_dir(dir)? {
        for index in fs::read_dir(space?.path())? {
            indexes.push(index?.path());
        }
    }
    Ok(indexes)
}

/// Merging, embedding and saving the indexes, one round at a time, off the
/// node's event loop.
#[derive(Debug)]
pub struct Tidying {
    indexes: Indexes,
    round: Option<JoinHandle<()>>,
    /// Held while rounds may go on.
    going: Arc<()>,
    saved: Instant,
}

impl Tidying {
    /// Tidies and saves `indexes`; the first save comes a minute from
    /// now.
    #[must_use]
    pub fn new(indexes: Indexes) -> Self {
        Self {
            indexes,
            round: None,
            going: Arc::default(),
            saved: Instant::now(),
        }
    }

    /// Begins a round, unless one is under way: it saves if it is time to,
    /// then merges and embeds until nothing is left to do or it is time to
    /// save again.
    pub fn next(&mut self) {
        if self
            .round
            .as_ref()
            .is_some_and(|round| !round.is_finished())
        {
            return;
        }
        let indexes = self.indexes.clone();
        let saves = is_due(self.saved.elapsed());
        if saves {
            self.saved = Instant::now();
        }
        let going = Arc::downgrade(&self.going);
        self.round = Some(spawn_blocking(move || {
            if saves {
                indexes.save();
            }
            let began = Instant::now();
            Round { going }.run(&indexes, || began.elapsed());
        }));
    }

    /// Saves the indexes as they are now, once the round under way ends.
    pub async fn end(self) {
        let Self {
            indexes,
            round,
            going,
            ..
        } = self;
        drop(going);
        if let Some(round) = round {
            drop(round.await);
        }
        // One that failed left the indexes as they were last saved.
        drop(spawn_blocking(move || indexes.save()).await);
    }
}

/// Whether it is time to save, so long after the last time.
fn is_due(since: Duration) -> bool {
    since >= SAVE_EVERY
}

/// Merging and embedding, a step at a time.
struct Round {
    /// Dropped once no step is to follow.
    going: Weak<()>,
}

impl Round {
    /// Merges and embeds until nothing is left to do or the round, which has
    /// lasted `so_far`, is over.
    fn run(&self, indexes: &Indexes, so_far: impl Fn() -> Duration) {
        while self.goes_on(so_far()) {
            indexes.tidy();
            match indexes.embed() {
                Embedded::Some => {}
                Embedded::All => return,
            }
        }
    }

    fn goes_on(&self, so_far: Duration) -> bool {
        self.going.upgrade().is_some() && !is_due(so_far)
    }
}

/// A round left a shard's index as it was: the replica's state could not
/// be read, or the index could not take the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the index stays as it was")]
#[non_exhaustive]
pub struct Unkept;

/// What a round takes from a replica's state, given what changed: every
/// key, or the changed keys with their values now. A key the shard does not
/// hold has none here, though the state may keep it on its way between two
/// shards; nor has one that tells of the graph, as a search does not ask who
/// may see what of it. `None` when the state's medium fails.
fn take(state: &oleaph_shard::ShardStateOn<AnyMedium>, followed: Followed) -> Option<Taken> {
    let (kv, held) = (state.kv(), state.shard().keys());
    let is_read = |key: &[u8]| held.contains(key) && !group::tells_of_graph(key);
    let changes = match &followed {
        Followed::Keys(keys) => keys
            .iter()
            .map(|key| {
                let value = if is_read(key) {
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
            .filter(|entry| entry.as_ref().map_or(true, |(key, _)| is_read(key)))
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
        let (query, most) = (search.query(), usize::from(search.most()));
        let hits = match search.depth() {
            Depth::Found => index.search(query, most),
            Depth::Reranked => {
                let reader = self.reader.as_deref();
                let unread = || Unsearched::Failed("this node has no reranker".to_owned());
                index.search_reranked(query, most, reader.ok_or_else(unread)?)
            }
            _ => return Err(Unsearched::Failed("no such depth of search".to_owned())),
        }
        .map_err(|error| {
            if let IndexError::Unread(why) = error {
                Unsearched::Failed(why.to_string())
            } else {
                Unsearched::Unindexed
            }
        })?;
        Ok(hits.iter().map(Hit::from).collect())
    }

    fn index(&self, shard: ShardId) -> Searched {
        self.of(shard).map(Searched::from).unwrap_or_default()
    }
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
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_client::{Depth, Hit, Search};
    use oleaph_graph::Vgp;
    use oleaph_index::{Embedded, Encoder, Index, Reader};
    use oleaph_infer::{Digest, Embedder, ModelFile, Reranker};
    use oleaph_net::{Searching as _, Unsearched};
    use oleaph_raft::Followed;
    use oleaph_shard::{Epoch, Shard, ShardId, ShardStateOn, SpaceId};
    use oleaph_storage::{
        AnyMedium, Command, End, KvStateOn, Outcome, Span, Version, WriteBatch, group,
    };

    use oleaph_words::Words;

    use super::{Indexes, Round, SAVE_EVERY, remove_saved, take};

    /// A shard of the keys before `m`, whose state keeps `a` and, on its way
    /// between two shards, `z`.
    fn state() -> ShardStateOn<AnyMedium> {
        let mut kv = KvStateOn::<AnyMedium>::default();
        let batch = WriteBatch::new().put("a", "1").put("z", "2");
        let applied = kv.apply(Version::new(1), Command::Kv(batch));
        assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::new(1));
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

    //= docs/search.md#search
    //# Properties of the graph's nodes and edges are not searched here.
    #[test]
    fn what_tells_of_the_graph_is_not_indexed() {
        let record = [&group::beside(Vgp::FIRST)[..], b"R\0\0\0\x01"].concat();
        // A person's name and city, as their vertex's record has them: text.
        let aki = "\x02\0\x01\0\x02\0\x03\0\x08\0AkiKyoto";
        let keys = [b"a".to_vec(), record, group::catalog(), group::grants()];
        let batch = keys
            .iter()
            .fold(WriteBatch::new(), |batch, key| batch.put(key.clone(), aki));
        let mut kv = KvStateOn::<AnyMedium>::default();
        let applied = kv.apply(Version::new(1), Command::Kv(batch));
        assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        let state = ShardStateOn::new(Shard::first(), kv);

        let (_, everything, _) = take(&state, Followed::Everything).unwrap();
        let of_a = (b"a".to_vec(), Some(aki.as_bytes().to_vec()));
        assert_eq!(everything, std::slice::from_ref(&of_a));
        let (_, changes, _) = take(&state, Followed::Keys(keys.to_vec())).unwrap();
        assert_eq!(changes.len(), keys.len(), "an index drops what it had");
        let valued: Vec<_> = changes.into_iter().filter(|(_, v)| v.is_some()).collect();
        assert_eq!(valued, [of_a]);
    }

    /// The indexes saved under `dir`, and the one of the first shard, with a
    /// document at each of `versions`, a part apiece.
    fn indexes(encoder: Encoder, dir: &Path, versions: u64) -> (Indexes, Arc<Index>) {
        let words = Words::new(dir.join("words"), encoder.clone());
        let indexes = Indexes::new(encoder, dir.to_owned(), words);
        let index = indexes.begin(ShardId::FIRST, SpaceId::DEFAULT);
        for at in 1..=versions {
            let document = (format!("doc{at}").into_bytes(), Some(b"tea".to_vec()));
            let _applied = index.apply(Version::new(at), [document]).unwrap();
        }
        (indexes, index)
    }

    /// The files of the parts saved in `dir`.
    fn parts(dir: &Path) -> Vec<std::path::PathBuf> {
        let files = fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
        files
            .filter(|file| file.extension().is_some_and(|kind| kind == "part"))
            .collect()
    }

    #[test]
    fn an_index_is_saved_until_its_shard_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (first, index) = indexes(Encoder::Lexical, dir.path(), 2);
        let again = first.begin(ShardId::FIRST, SpaceId::DEFAULT);
        assert!(Arc::ptr_eq(&index, &again), "the one it has");
        let at = first.dir_of(SpaceId::DEFAULT, ShardId::FIRST);
        assert_eq!(Index::saved_at(&at), None);
        first.save();
        assert_eq!(Index::saved_at(&at), Some(Version::new(2)));
        drop((first, index, again));

        let (opened, saved) = indexes(Encoder::Lexical, dir.path(), 0);
        assert_eq!(saved.len(), 2, "as saved");
        opened.drop_others(&BTreeSet::from([ShardId::FIRST]));
        assert!(opened.of(ShardId::FIRST).is_some() && at.exists(), "here");
        opened.drop_others(&BTreeSet::new());
        assert!(opened.of(ShardId::FIRST).is_none() && !at.exists(), "gone");
    }

    #[test]
    fn an_index_saved_of_a_shard_that_is_gone_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _index) = indexes(Encoder::Lexical, dir.path(), 1);
        before.save();
        let at = before.dir_of(SpaceId::DEFAULT, ShardId::FIRST);
        let (after, _none) = indexes(Encoder::Lexical, dir.path(), 0);
        after.drop_others(&BTreeSet::from([ShardId::FIRST]));
        assert!(at.exists(), "here");
        after.drop_others(&BTreeSet::new());
        assert!(!at.exists(), "gone");
    }

    #[test]
    fn a_saved_index_stays_until_its_replica_is_back_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let (indexes, _index) = indexes(Encoder::Lexical, dir.path(), 2);
        indexes.save();
        let at = indexes.dir_of(SpaceId::DEFAULT, ShardId::FIRST);
        remove_saved(&at, || Version::new(1));
        assert!(at.exists(), "it may still learn that it is searchable");
        remove_saved(&at, || Version::new(2));
        assert!(!at.exists());
    }

    #[test]
    fn tidying_merges_what_the_rounds_left() {
        let dir = tempfile::tempdir().unwrap();
        let (indexes, index) = indexes(Encoder::Lexical, dir.path(), 0);
        for at in 1..=32 {
            let document = (format!("doc{at}").into_bytes(), Some(b"tea".to_vec()));
            let _applied = index.apply(Version::new(at), [document]).unwrap();
            indexes.save();
        }
        let at = indexes.dir_of(SpaceId::DEFAULT, ShardId::FIRST);
        let before = parts(&at).len();
        indexes.tidy();
        indexes.save();
        assert!(parts(&at).len() < before, "fewer than {before}");
    }

    #[test]
    fn a_damaged_index_is_dropped_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (indexes, index) = indexes(Encoder::Lexical, dir.path(), 1);
        indexes.save();
        assert_eq!(indexes.each(|each| each.search("tea", 1)).len(), 1);
        let at = indexes.dir_of(SpaceId::DEFAULT, ShardId::FIRST);
        for part in parts(&at) {
            let len = fs::metadata(&part).unwrap().len();
            fs::write(&part, vec![0xff; usize::try_from(len).unwrap()]).unwrap();
        }
        assert!(index.search("tea", 1).is_err(), "damaged");
        assert!(indexes.each(|each| each.search("tea", 1)).is_empty());
        assert!(indexes.of(ShardId::FIRST).is_none(), "dropped");
        assert!(!at.exists(), "removed");
    }

    /// An encoder of a small model.
    fn embedded() -> Encoder {
        let model = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../search/infer/tests/tiny.glevemb1"
        );
        let digest = Digest::of(&fs::read(model).unwrap());
        let model = Embedder::open(&ModelFile::new(model, digest)).unwrap();
        Encoder::Embedded(Arc::new(model))
    }

    /// A reader with a small model.
    fn reader() -> Reader {
        let model = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../search/infer/tests/ranker.glevemb1"
        );
        let digest = Digest::of(&fs::read(model).unwrap());
        Reader::new(Reranker::open(&ModelFile::new(model, digest)).unwrap())
    }

    #[test]
    fn a_reranked_search_needs_a_reader() {
        let dir = tempfile::tempdir().unwrap();
        let (indexes, index) = indexes(Encoder::Lexical, dir.path(), 0);
        let documents = ["sea", "sea ship", "sea fire"]
            .map(|text| (text.as_bytes().to_vec(), Some(text.as_bytes().to_vec())));
        let _applied = index.apply(Version::new(1), documents).unwrap();
        let search = Search::new("sea", 2);
        let deep = search.clone().at(Depth::Reranked);
        let found = |here: &Indexes, asked| here.search(ShardId::FIRST, asked);
        assert_eq!(
            found(&indexes, &deep),
            Err(Unsearched::Failed("this node has no reranker".to_owned()))
        );
        let reading = indexes.clone().read_by(reader());
        let expected = index.search_reranked("sea", 2, &reader()).unwrap();
        let expected: Vec<_> = expected.iter().map(Hit::from).collect();
        assert_eq!(found(&reading, &deep), Ok(expected.clone()));
        assert_ne!(found(&reading, &search), Ok(expected), "not unless asked");
        assert_eq!(found(&reading, &search), found(&indexes, &search));
    }

    #[test]
    fn embedding_goes_on_until_all_is() {
        let dir = tempfile::tempdir().unwrap();
        let (lexical, _) = indexes(Encoder::Lexical, &dir.path().join("words"), 1);
        assert_eq!(lexical.embed(), Embedded::All, "embeds nothing");
        let (embedded, _) = indexes(embedded(), &dir.path().join("both"), 1);
        assert_eq!(embedded.embed(), Embedded::Some);
        assert_eq!(embedded.embed(), Embedded::All);
    }

    #[test]
    fn a_round_embeds_all_unless_it_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let (indexes, index) = indexes(embedded(), dir.path(), 0);
        // More than are embedded at a time.
        let documents = (0..600).map(|n| {
            let text = format!("tea {n}").into_bytes();
            (text.clone(), Some(text))
        });
        let _applied = index.apply(Version::new(1), documents).unwrap();
        let node = Arc::new(());
        let round = Round {
            going: Arc::downgrade(&node),
        };
        assert!(!round.goes_on(SAVE_EVERY), "it is time to save");
        round.run(&indexes, || Duration::ZERO);
        assert_eq!(indexes.embed(), Embedded::All, "none is left");
        drop(node);
        assert!(!round.goes_on(Duration::ZERO), "the node stops");
    }
}
