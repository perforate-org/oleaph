//! The chunks of large objects follow the replicas of their shards, and
//! the keys that name them into another namespace: nodes that each keep a
//! depot, and shards that apply each write at once.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::ops::Bound;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_client::{Call, Chunk, ChunkName, Reply, Shards, Sought};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_objects::{
    BucketName, Catalog, Depot, Following, Keys, Mended, Mending, ObjectKey, Refused, Upload, When,
};
use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
use oleaph_storage::{
    Command, Cut, Deadline, End, Export, KvState, Retention, Span, TxnId, Version, WriteBatch,
};

/// The namespace of the catalog, in two shards.
const NOTES: NamespaceId = NamespaceId::new(7);
/// The one its keys move to, in one.
const LEDGER: NamespaceId = NamespaceId::new(8);

/// Where the second shard of [`NOTES`] starts.
const SECOND: &[u8] = b"objects/bkt/k/m";

const LOW: ShardId = ShardId::new(1);
const HIGH: ShardId = ShardId::new(2);
const MOVED: ShardId = ShardId::new(3);

/// When all happens, in seconds: before the chunks' files were written, as
/// far as a sweep goes by it.
const NOW: u64 = 1_700_000_000;

/// The moment `seconds` after the epoch.
fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A chunk's length.
const MEBIBYTE: usize = 1 << 20;

/// What the nodes keep, and what the client knows of them.
#[derive(Debug, Default)]
struct Told {
    shards: BTreeMap<ShardId, KvState>,
    holders: BTreeMap<ShardId, BTreeSet<NodeId>>,
    down: BTreeSet<NodeId>,
    /// What [`HIGH`] holds once a node is given a chunk of [`MOVED`].
    late: Option<KvState>,
}

impl Told {
    /// Notes that a node was given a chunk of `shard`.
    fn given(&mut self, shard: ShardId) {
        let late = self.late.take_if(|_| shard == MOVED);
        self.shards.extend(late.map(|late| (HIGH, late)));
    }
}

/// Six nodes, each with a depot, and the shards of two namespaces.
#[derive(Debug)]
struct World {
    told: Mutex<Told>,
    depots: BTreeMap<NodeId, Arc<Depot>>,
    _dir: tempfile::TempDir,
}

/// The nodes numbered so.
fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
    ids.iter().copied().map(NodeId::new).collect()
}

impl World {
    /// Nodes 1 to 3 hold every shard.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let depot = |id: u64| Depot::open(dir.path().join(id.to_string())).unwrap();
        let depots = (1..=6).map(|id| (NodeId::new(id), Arc::new(depot(id))));
        let world = Self {
            depots: depots.collect(),
            told: Mutex::default(),
            _dir: dir,
        };
        for shard in [LOW, HIGH, MOVED] {
            let fresh = KvState::new(Retention::DEFAULT);
            let _none = world.told().shards.insert(shard, fresh);
            world.place(shard, &[1, 2, 3]);
        }
        world
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap()
    }

    /// Has the client know that `ids` hold `shard`.
    fn place(&self, shard: ShardId, ids: &[u64]) {
        let _before = self.told().holders.insert(shard, nodes(ids));
    }

    fn down(&self, ids: &[u64]) {
        self.told().down = nodes(ids);
    }

    const fn catalog(&self, namespace: NamespaceId) -> Catalog<Keys<'_, Self>> {
        Catalog::new(Keys::of(self, namespace))
    }

    /// Puts an object of a chunk of each of `fill`, at `key`.
    async fn put(&self, namespace: NamespaceId, key: &str, fill: &[u8]) -> Vec<ChunkName> {
        let chunks = fill.iter().map(|byte| vec![*byte; MEBIBYTE]);
        let chunks: Vec<Vec<u8>> = chunks.collect();
        let catalog = self.catalog(namespace);
        let _made = catalog.create(&bucket(), at(NOW)).await;
        let upload = Upload::of(chunks.concat());
        let to: ObjectKey = key.parse().unwrap();
        let _entry = catalog
            .put((&bucket(), &to), upload, When::Always, at(NOW))
            .await
            .unwrap();
        chunks.iter().map(|chunk| ChunkName::of(chunk)).collect()
    }

    /// The nodes that keep the chunk `name`.
    fn keep(&self, namespace: NamespaceId, name: ChunkName) -> Vec<u64> {
        let has = |depot: &Depot| depot.chunk(namespace, name).unwrap().is_some();
        let keep = self.depots.iter().filter(|(_, depot)| has(depot));
        keep.map(|(id, _)| id.get()).collect()
    }

    /// Has node `id` lose the chunk `name`, as a disk may.
    fn lose(&self, namespace: NamespaceId, id: u64, name: ChunkName) {
        let leaving = self.depots[&NodeId::new(id)].leave(namespace, name);
        if let Some(leaving) = leaving.unwrap() {
            assert!(leaving.go().unwrap(), "lost");
        }
    }

    /// Mends the chunks that node `id` keeps of [`NOTES`].
    async fn mend(&self, id: u64) -> Mended {
        let id = NodeId::new(id);
        let mending = Mending::new(self, &self.depots[&id], id);
        mending.mend(NOTES, at(NOW)).await.unwrap()
    }

    /// Moves the entries of `from` to `into`, as a move of its keys does.
    fn carry(&self, from: &[ShardId], into: ShardId) {
        let entries = from.iter().flat_map(|shard| self.entries(*shard));
        let batch = entries.fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(key, value)
        });
        let state = &mut *self.told();
        let into = state.shards.get_mut(&into).unwrap();
        let _outcome = apply(into, Command::Kv(batch));
    }

    /// What `shard` holds.
    fn entries(&self, shard: ShardId) -> Vec<(Vec<u8>, Vec<u8>)> {
        let state = &self.told().shards[&shard];
        let latest = state.latest();
        let entries = latest.range(Bound::Unbounded, Bound::Unbounded);
        let owned = entries.map(|entry| {
            let (key, value) = entry.unwrap();
            (key.into_owned(), value.into_owned())
        });
        owned.collect()
    }
}

/// The shard `id`, with the keys it holds.
fn spanning(id: ShardId) -> Shard {
    let (namespace, start, end) = match id {
        LOW => (NOTES, &b""[..], End::Before(SECOND.to_vec())),
        HIGH => (NOTES, SECOND, End::Unbounded),
        _ => (LEDGER, &b""[..], End::Unbounded),
    };
    Shard::new(namespace, id, Span::new(start, end).unwrap(), Epoch::new(1))
}

/// Every key.
fn all() -> Span {
    Span::new("", End::Unbounded).unwrap()
}

fn bucket() -> BucketName {
    "bkt".parse().unwrap()
}

fn apply(state: &mut KvState, command: Command) -> oleaph_storage::Outcome {
    let next = Version::new(state.version().get() + 1);
    state
        .apply_at(next, Deadline::from_millis(1), command)
        .unwrap()
}

/// What the leader of `shard`, whose state is `state`, answers a catalog.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a catalog makes no other call"
)]
fn answer(state: &mut KvState, shard: ShardId, call: Call) -> Option<Reply> {
    let now = Deadline::from_millis(1);
    Some(match call {
        Call::Propose(command) => Reply::Applied(apply(state, command)),
        Call::Latest(keys) => {
            let latest = state.latest_by(now);
            let held = keys.iter().map(|key| latest.get(key).unwrap());
            let values = held.map(|value| value.map(std::borrow::Cow::into_owned));
            Reply::Values(state.version(), values.collect())
        }
        Call::LatestSlice(span, slicing) => {
            Reply::Slice(slicing.read(&span, &mut state.latest_by(now)).unwrap())
        }
        Call::Begin => Reply::Begun {
            shard: spanning(shard),
            at: state.version(),
        },
        Call::Parcel { at, span } => {
            let few = NonZeroU64::new(200)?;
            let mut export = Export::new(span, at, Cut::new(few, few));
            Reply::Parcel(export.next_parcel(state).ok()?.ok()?)
        }
        _ => return None,
    })
}

impl Shards for World {
    fn locate(&self, namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
        Some(match namespace {
            LEDGER => MOVED,
            _ if key < SECOND => LOW,
            _ => HIGH,
        })
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        answer(self.told().shards.get_mut(&shard)?, shard, call)
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(1)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        self.told().holders.get(&shard).cloned()
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "one replica is asked of its chunks alone"
    )]
    async fn call_on(&self, shard: ShardId, node: NodeId, call: Call) -> Option<Reply> {
        let namespace = if shard == MOVED { LEDGER } else { NOTES };
        if self.told().down.contains(&node) {
            return None;
        }
        let depot = &self.depots[&node];
        Some(match call {
            Call::Hold(chunk) => {
                depot.hold(namespace, &chunk).unwrap();
                self.told().given(shard);
                Reply::Held(chunk.name())
            }
            Call::Chunk(name) => Reply::Chunk(depot.chunk(namespace, name).unwrap()),
            Call::Affirm(name) => depot
                .affirm(namespace, name)
                .unwrap()
                .map_or(Reply::Chunk(None), Reply::Held),
            _ => return None,
        })
    }

    async fn elsewhere(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        asked: &BTreeSet<NodeId>,
    ) -> Sought {
        let down = self.told().down.clone();
        let others = self.depots.iter().filter(|(id, _)| !asked.contains(id));
        let mut up = others.filter(|(id, _)| !down.contains(id));
        let found: Option<Chunk> = up.find_map(|(_, depot)| depot.chunk(namespace, name).unwrap());
        match found {
            Some(chunk) => Sought::Found(chunk),
            None if down.is_empty() => Sought::Nowhere,
            None => Sought::Unanswered,
        }
    }
}

/// What came of a round: pulled, lacking, left and staying.
const fn came(mended: Mended) -> [u64; 4] {
    [
        mended.pulled(),
        mended.lacking(),
        mended.left(),
        mended.staying(),
    ]
}

#[tokio::test]
async fn a_node_pulls_the_chunks_it_is_to_keep_and_lacks() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1, 2, 3]).await;
    let _settled = world.mend(3).await;
    world.lose(NOTES, 3, names[0]);
    world.lose(NOTES, 3, names[2]);
    let mended = world.mend(3).await;
    assert_eq!(came(mended), [2, 0, 0, 0], "both");
    assert!(mended.is_whole());
    for name in names {
        assert_eq!(world.keep(NOTES, name), [1, 2, 3]);
    }
    assert_eq!(came(world.mend(3).await), [0; 4], "nothing more to do");
}

#[tokio::test]
async fn a_chunk_no_node_has_is_counted_as_lacking() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1, 2]).await;
    for id in 1..=3 {
        world.lose(NOTES, id, names[0]);
    }
    let mended = world.mend(1).await;
    assert_eq!(came(mended), [0, 1, 0, 0]);
    assert!(!mended.is_whole());
}

#[tokio::test]
async fn chunks_follow_a_shard_whose_replicas_all_moved() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1, 2]).await;
    let kept = world.keep(NOTES, names[0]);
    world.place(LOW, &[4, 5, 6]);
    // A read finds what only the nodes that held it have.
    let to: ObjectKey = "a".parse().unwrap();
    let catalog = world.catalog(NOTES);
    let object = catalog.get(&bucket(), &to).await.unwrap();
    assert_eq!(object.size(), 2 << 20);
    assert_eq!(world.keep(NOTES, names[0]), kept, "still there alone");
    // The first to leave hands them on, and the new replicas pull none.
    let mended = world.mend(1).await;
    assert_eq!(came(mended), [0, 0, 2, 0]);
    assert!(mended.is_whole());
    assert_eq!(came(world.mend(5).await), [0; 4], "handed already");
    for id in [2, 3] {
        let _mended = world.mend(id).await;
    }
    for name in names {
        assert_eq!(world.keep(NOTES, name), [4, 5, 6]);
    }
}

#[tokio::test]
async fn a_new_replica_pulls_from_one_that_left() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    world.place(LOW, &[4, 5, 6]);
    assert_eq!(came(world.mend(4).await), [1, 0, 0, 0]);
    assert!(world.keep(NOTES, names[0]).contains(&4));
}

#[tokio::test]
async fn a_node_keeps_a_chunk_until_every_new_replica_has_it() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    world.place(LOW, &[4, 5, 6]);
    world.down(&[6]);
    let mended = world.mend(1).await;
    assert_eq!(came(mended), [0, 0, 0, 1], "one did not say");
    assert!(!mended.is_whole());
    assert!(world.keep(NOTES, names[0]).contains(&1), "kept");
    world.down(&[]);
    assert_eq!(came(world.mend(1).await), [0, 0, 1, 0]);
    assert!(!world.keep(NOTES, names[0]).contains(&1), "let go of");
}

#[tokio::test]
async fn a_node_that_never_had_a_chunk_lets_go_of_none() {
    let world = World::new();
    let _names = world.put(NOTES, "a", &[1]).await;
    assert_eq!(came(world.mend(4).await), [0, 0, 0, 0]);
}

#[tokio::test]
async fn a_node_keeps_what_it_does_not_know_the_place_of() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    world.place(LOW, &[]);
    assert_eq!(came(world.mend(1).await), [0; 4]);
    assert!(world.keep(NOTES, names[0]).contains(&1));
}

#[tokio::test]
async fn a_chunk_of_objects_in_two_shards_is_kept_with_both() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    assert_eq!(world.put(NOTES, "z", &[1]).await, names, "the same bytes");
    world.place(LOW, &[4]);
    assert_eq!(came(world.mend(1).await), [0; 4], "of the second");
    world.place(HIGH, &[5]);
    assert_eq!(came(world.mend(1).await), [0, 0, 1, 0]);
    let keep = world.keep(NOTES, names[0]);
    assert!(keep.contains(&4) && keep.contains(&5), "handed to both");
}

#[tokio::test]
async fn a_chunk_nothing_names_is_swept_once_old() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    let to: ObjectKey = "a".parse().unwrap();
    world.catalog(NOTES).delete(&bucket(), &to).await.unwrap();
    assert_eq!(world.mend(1).await.swept(), 0, "it may be of a put");
    let one = NodeId::new(1);
    let mending = Mending::new(&world, &world.depots[&one], one);
    let mended = mending.mend(NOTES, at(4_000_000_000)).await.unwrap();
    assert_eq!(mended.swept(), 1);
    assert!(!world.keep(NOTES, names[0]).contains(&1));
}

#[tokio::test]
async fn chunks_follow_keys_into_another_namespace() {
    let world = World::new();
    world.place(MOVED, &[4, 5, 6]);
    let before = world.put(NOTES, "a", &[1, 2]).await;
    let span = all();
    let mut following = Following::begin(&world, (NOTES, LEDGER), &span)
        .await
        .unwrap();
    for name in &before {
        assert!(world.keep(LEDGER, *name).len() >= 2, "before the keys move");
    }
    let during = world.put(NOTES, "z", &[2, 3]).await;
    world.carry(&[LOW, HIGH], MOVED);
    assert_eq!(following.finish().await, Ok(1), "the one put meanwhile");
    assert!(world.keep(LEDGER, during[1]).len() >= 2);
    assert_eq!(following.finish().await, Ok(0), "no more");
    let moved = world.catalog(LEDGER);
    for key in ["a", "z"] {
        let to: ObjectKey = key.parse().unwrap();
        assert_eq!(moved.get(&bucket(), &to).await.unwrap().size(), 2 << 20);
    }
}

#[tokio::test]
async fn what_is_put_while_chunks_are_copied_is_copied_before_the_keys_move() {
    let world = World::new();
    let _first = world.put(NOTES, "a", &[1]).await;
    let during = world.put(NOTES, "z", &[2]).await;
    let fresh = KvState::new(Retention::DEFAULT);
    let put = world.told().shards.insert(HIGH, fresh);
    world.told().late = put;
    let _following = Following::begin(&world, (NOTES, LEDGER), &all())
        .await
        .unwrap();
    assert!(world.keep(LEDGER, during[0]).len() >= 2);
}

#[tokio::test]
async fn only_the_chunks_of_the_keys_that_move_follow() {
    let world = World::new();
    let stays = world.put(NOTES, "a", &[1]).await;
    let goes = world.put(NOTES, "z", &[2]).await;
    let high = Span::new(SECOND, End::Unbounded).unwrap();
    let _following = Following::begin(&world, (NOTES, LEDGER), &high)
        .await
        .unwrap();
    assert!(world.keep(LEDGER, stays[0]).is_empty());
    assert!(world.keep(LEDGER, goes[0]).len() >= 2);
}

#[tokio::test]
async fn no_chunk_follows_keys_past_the_catalog() {
    let world = World::new();
    let named = world.put(NOTES, "a", &[1]).await;
    let past = Span::new("p", End::Unbounded).unwrap();
    let _following = Following::begin(&world, (NOTES, LEDGER), &past)
        .await
        .unwrap();
    assert!(world.keep(LEDGER, named[0]).is_empty());
}

#[tokio::test]
async fn keys_do_not_move_without_their_chunks() {
    let span = all();
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    for id in 1..=3 {
        world.lose(NOTES, id, names[0]);
    }
    let refused = Following::begin(&world, (NOTES, LEDGER), &span).await;
    assert_eq!(refused.err(), Some(Refused::Lost));
}

#[tokio::test]
async fn keys_do_not_move_where_too_few_hold_their_chunks() {
    let span = all();
    let world = World::new();
    let _names = world.put(NOTES, "a", &[1]).await;
    world.place(MOVED, &[4, 5, 6]);
    world.down(&[4, 5]);
    let refused = Following::begin(&world, (NOTES, LEDGER), &span).await;
    assert!(matches!(refused.err(), Some(Refused::Store(_))), "unheld");
}
