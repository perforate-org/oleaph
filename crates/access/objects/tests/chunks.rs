//! The chunks of large objects follow the replicas of their shards, and
//! the keys that name them into another space: nodes that each keep a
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

use oleaph_client::{
    Audited, Call, Chunk, ChunkName, Look, Part, Reply, Request, Shards, Share, Sharing, Sight,
    Swept,
};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::{Keeper, Layouts, Room};
use oleaph_objects::{
    Auditing, BucketName, Catalog, Depot, Doubts, Following, Keys, Marked, Mended, Mending,
    ObjectKey, Refused, Seed, Upload, When,
};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Command, Cut, Deadline, End, Export, KvState, Retention, Span, TxnId, Version, Window,
    WriteBatch,
};

/// The space of the catalog, in two shards.
const NOTES: SpaceId = SpaceId::new(7);
/// The one its keys move to, in one.
const LEDGER: SpaceId = SpaceId::new(8);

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
    /// Those that show a leaf of another chunk for one that they lack.
    lying: BTreeSet<NodeId>,
    layouts: Arc<Layouts>,
    /// How the spaces are kept: as crash fault tolerant ones, if nothing
    /// is said.
    assurance: Option<Assurance>,
    /// What [`LOW`] held long ago, if enough of its members that are asked how
    /// far it is are as far behind.
    behind: Option<KvState>,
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

/// Seven nodes, each with a depot, and the shards of two spaces.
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
        let depots = (1..=7).map(|id| (NodeId::new(id), Arc::new(depot(id))));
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

    /// Has nodes `ids` be the keepers of pieces, and everyone know it.
    fn seat(&self, ids: &[u64]) {
        let room = Room::new(10).unwrap();
        let keepers = ids
            .iter()
            .map(|id| Keeper::new(NodeId::new(*id), room, None));
        let keepers: Vec<Keeper> = keepers.collect();
        let told = &mut *self.told();
        let next = told.layouts.next(&keepers, &BTreeSet::new());
        told.layouts = Arc::new(next.unwrap());
    }

    /// What each node keeps of the chunk `name`, in the order of the parts.
    fn kept_parts(&self, space: SpaceId, name: ChunkName) -> Vec<(String, u64)> {
        let nodes = self.depots.iter().flat_map(|(id, depot)| {
            let kept = depot.kept(space).unwrap().remove(&name);
            let parts = kept.unwrap_or_default().into_iter();
            parts.map(|part| (part.to_string(), id.get()))
        });
        let mut parts: Vec<(String, u64)> = nodes.collect();
        parts.sort();
        parts
    }

    /// Has the committee of [`LOW`] be the nodes `ids`.
    fn elect(&self, ids: &[u64]) {
        self.told().assurance = Some(Assurance::Bft);
        self.place(LOW, ids);
    }

    fn down(&self, ids: &[u64]) {
        self.told().down = nodes(ids);
    }

    const fn catalog(&self, space: SpaceId) -> Catalog<Keys<'_, Self>> {
        Catalog::new(Keys::of(self, space))
    }

    /// Puts an object of a chunk of each of `fill`, at `key`.
    async fn put(&self, space: SpaceId, key: &str, fill: &[u8]) -> Vec<ChunkName> {
        let chunks = fill.iter().map(|byte| vec![*byte; MEBIBYTE]);
        let chunks: Vec<Vec<u8>> = chunks.collect();
        let catalog = self.catalog(space);
        let _made = catalog.create(&bucket(), at(NOW)).await;
        let upload = Upload::of(chunks.concat());
        let to: ObjectKey = key.parse().unwrap();
        let _entry = catalog
            .put((&bucket(), &to), upload, When::Always, at(NOW))
            .await
            .unwrap();
        chunks.iter().map(|chunk| ChunkName::of(chunk)).collect()
    }

    /// The nodes that keep the chunk `name` whole.
    fn keep(&self, space: SpaceId, name: ChunkName) -> Vec<u64> {
        let has = |depot: &Depot| depot.chunk(space, name).unwrap().is_some();
        let keep = self.depots.iter().filter(|(_, depot)| has(depot));
        keep.map(|(id, _)| id.get()).collect()
    }

    /// Has node `id` lose the chunk `name`, as a disk may.
    fn lose(&self, space: SpaceId, id: u64, name: ChunkName) {
        let leaving = self.depots[&NodeId::new(id)].leave(space, name, Part::Whole);
        if let Some(leaving) = leaving.unwrap() {
            assert!(leaving.go().unwrap(), "lost");
        }
    }

    /// Mends the chunks that node `id` keeps of [`NOTES`].
    async fn mend(&self, id: u64) -> Mended {
        self.mend_at(id, NOW).await
    }

    /// Mends them `seconds` after the epoch.
    async fn mend_at(&self, id: u64, seconds: u64) -> Mended {
        let id = NodeId::new(id);
        let marked = Marked::read(self, NOTES, at(seconds)).await.unwrap();
        let mending = Mending::new(self, &self.depots[&id], id);
        mending.mend(&marked).await.unwrap()
    }

    /// What node `id` finds of each other whose chunks of [`NOTES`] it audits
    /// `hours` hours after [`NOW`]: the node, what it did, and how often.
    async fn audit(&self, id: u64, hours: u64, doubts: &mut Doubts) -> Vec<(u64, Audited, u64)> {
        let now = at(NOW + hours * 3600);
        let marked = Marked::read(self, NOTES, now).await.unwrap();
        let id = NodeId::new(id);
        let auditing = Auditing::new(self, &self.depots[&id], id);
        let seed = Seed::new([u8::try_from(hours).unwrap(); 32]);
        let audits = auditing.audit(&marked, seed, doubts).await.unwrap();
        let each = audits.iter();
        each.map(|(node, found, count)| (node.get(), found, count))
            .collect()
    }

    /// Has node `id` lose every part it has of the chunk `name`.
    fn lose_parts(&self, id: u64, name: ChunkName) {
        let depot = &self.depots[&NodeId::new(id)];
        for part in depot.kept(NOTES).unwrap().remove(&name).unwrap() {
            let leaving = depot.leave(NOTES, name, part).unwrap().unwrap();
            assert!(leaving.go().unwrap(), "lost");
        }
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
    let (space, start, end) = match id {
        LOW => (NOTES, &b""[..], End::Before(SECOND.to_vec())),
        HIGH => (NOTES, SECOND, End::Unbounded),
        _ => (LEDGER, &b""[..], End::Unbounded),
    };
    Shard::new(space, id, Span::new(start, end).unwrap(), Epoch::new(1))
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
        Call::Latest(keys, _) => {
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
        Call::AsOf(asked) => {
            let looks = asked.looks().iter();
            let sights = looks.map(|look| swept(state, shard, look));
            Reply::AsOf(sights.collect::<Option<_>>()?)
        }
        _ => return None,
    })
}

/// What `look` of a scan finds in `shard`, whose state is `state`: nothing, if
/// it is none.
fn swept(state: &KvState, shard: ShardId, look: &Look) -> Option<Sight> {
    let Look::Sweep(window) = look else {
        return None;
    };
    let (front, rest) = spanning(shard).keys().head(window.span())?;
    let front = Window::new(front, window.order(), window.limit());
    let latest = state.latest_by(Deadline::from_millis(1));
    let held = latest.window(&front).map(|entry| {
        let (key, value) = entry.unwrap();
        (key.into_owned(), value.into_owned())
    });
    let rest = rest.map(|rest| rest.start().to_vec());
    Some(Sight::Swept(Swept::new(held.collect(), rest)))
}

impl Shards for World {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        Some(match space {
            LEDGER => MOVED,
            _ if key < SECOND => LOW,
            _ => HIGH,
        })
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        self.told().assurance.or(Some(Assurance::Cft))
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let told = &mut *self.told();
        let newest = matches!(call, Call::Begin | Call::Parcel { .. });
        let behind = told.behind.as_mut().filter(|_| newest && shard == LOW);
        let state = match behind {
            Some(behind) => behind,
            None => told.shards.get_mut(&shard)?,
        };
        answer(state, shard, call)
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

    fn layouts(&self) -> Arc<Layouts> {
        Arc::clone(&self.told().layouts)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        self.depots.keys().copied().collect()
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let (handed, space, sharing) = match request {
            Request::Shard(MOVED, Call::Share(sharing)) => (Some(MOVED), LEDGER, sharing),
            Request::Shard(shard, Call::Share(sharing)) => (Some(shard), NOTES, sharing),
            Request::Share(space, sharing) => (None, space, sharing),
            Request::Map | Request::Shard(..) | Request::Judge(_) | _ => return None,
        };
        if self.told().down.contains(&node) {
            return None;
        }
        let depot = &self.depots[&node];
        Some(match sharing {
            Sharing::Hold(share) => {
                depot.hold(space, &share).unwrap();
                if let Some(shard) = handed {
                    self.told().given(shard);
                }
                Reply::Held(share.chunk())
            }
            Sharing::Give(name, part) => {
                let given = depot.give(space, name, part).unwrap();
                Reply::Shares(given.into_iter().collect())
            }
            Sharing::Affirm(name, part) => depot
                .affirm(space, name, part)
                .unwrap()
                .map_or(Reply::Shares(Vec::new()), Reply::Held),
            Sharing::Any(name) => Reply::Shares(depot.shares(space, name).unwrap()),
            Sharing::Prove(name, part, leaf) => {
                let given = depot.give(space, name, part).unwrap();
                let other = Share::Whole(Chunk::new(vec![9; MEBIBYTE]).unwrap());
                let lie = self.told().lying.contains(&node).then_some(other);
                given
                    .or(lie)
                    .and_then(|share| share.prove(leaf))
                    .map_or_else(|| Reply::Shares(Vec::new()), Reply::Proof)
            }
            _ => return None,
        })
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
    let mended = world.mend_at(1, 4_000_000_000).await;
    assert_eq!(mended.swept(), 1);
    assert!(!world.keep(NOTES, names[0]).contains(&1));
}

#[tokio::test]
async fn members_that_tell_of_an_old_catalog_have_nothing_swept() {
    let world = World::new();
    world.elect(&[1, 2, 3, 4]);
    let names = world.put(NOTES, "a", &[1]).await;
    world.told().behind = Some(KvState::new(Retention::DEFAULT));
    let mended = world.mend_at(1, 4_000_000_000).await;
    assert_eq!(mended.swept(), 0, "it is named");
    assert_ne!(world.kept_parts(NOTES, names[0]), Vec::new());
    assert!(!mended.is_whole(), "the others are yet to cut their pieces");
}

#[tokio::test]
async fn a_chunk_that_no_one_knows_who_is_to_keep_is_looked_at_again() {
    let world = World::new();
    let _names = world.put(NOTES, "a", &[1]).await;
    assert!(world.mend(1).await.is_whole());
    let holders = world.told().holders.remove(&LOW).unwrap();
    let mended = world.mend(1).await;
    assert_eq!(mended.unplaced(), 1);
    assert!(!mended.is_whole());
    let _none = world.told().holders.insert(LOW, holders);
    assert_eq!(world.mend(1).await.unplaced(), 0);
}

#[tokio::test]
async fn chunks_follow_keys_into_another_space() {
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

/// The nodes that keep each piece of the code `4+2`, in order, if every node
/// that keeps a part of the chunk `name` keeps the one piece alone.
fn pieces(world: &World, name: ChunkName) -> BTreeSet<u64> {
    let parts = world.kept_parts(NOTES, name);
    let which: Vec<&str> = parts.iter().map(|(part, _)| part.as_str()).collect();
    let all = ["4+2.0", "4+2.1", "4+2.2", "4+2.3", "4+2.4", "4+2.5"];
    assert_eq!(which, all, "each once: {parts:?}");
    parts.iter().map(|(_, id)| *id).collect()
}

/// Mends what every node keeps, twice, as what one hands over may let another
/// go on.
async fn mend_all(world: &World) {
    for id in [1, 2, 3, 4, 5, 6, 7, 1, 2, 3, 4, 5, 6, 7] {
        let _mended = world.mend(id).await;
    }
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# the replicas keep the chunk whole and the pieces are made later
#[tokio::test]
async fn chunks_kept_whole_turn_into_pieces_once_there_are_keepers() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1, 2]).await;
    world.seat(&[1, 2, 3, 4, 5, 6]);
    mend_all(&world).await;
    for name in &names {
        assert_eq!(pieces(&world, *name).len(), 6, "on a node each");
        assert!(world.keep(NOTES, *name).is_empty());
    }
    assert!(world.mend(1).await.is_whole());
    // One leaves and another comes: its pieces are made anew.
    world.down(&[2]);
    world.seat(&[1, 3, 4, 5, 6, 7]);
    let mended = world.mend(7).await;
    assert_eq!((mended.pulled(), mended.lacking()), (2, 0));
    let to: ObjectKey = "a".parse().unwrap();
    let read = world.catalog(NOTES).get(&bucket(), &to).await.unwrap();
    assert_eq!(read.size(), 2 << 20);
    world.down(&[]);
    mend_all(&world).await;
    for name in names {
        assert_eq!(pieces(&world, name), [1, 3, 4, 5, 6, 7].into());
    }
}

#[tokio::test]
async fn an_object_put_to_keepers_lies_in_pieces_at_once() {
    let world = World::new();
    world.seat(&[2, 3, 4, 5, 6, 7]);
    let names = world.put(NOTES, "a", &[1]).await;
    world.lose(NOTES, 1, names[0]);
    let _mended = world.mend(2).await;
    mend_all(&world).await;
    assert_eq!(pieces(&world, names[0]).len(), 6);
    assert_eq!(world.mend(2).await.lacking(), 0);
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# pieces move to their new places first, and the old ones are deleted once
//# everyone holds theirs
#[tokio::test]
async fn a_piece_stays_until_every_other_is_where_it_is_to_be() {
    let world = World::new();
    world.seat(&[1, 2, 3, 4, 5, 6]);
    let names = world.put(NOTES, "a", &[1]).await;
    mend_all(&world).await;
    world.seat(&[2, 3, 4, 5, 6, 7]);
    let mended = world.mend(1).await;
    assert_eq!(came(mended), [0, 0, 0, 1], "7 has none yet");
    assert_eq!(came(world.mend(7).await), [1, 0, 0, 0]);
    assert_eq!(came(world.mend(1).await), [0, 0, 1, 0]);
    assert_eq!(pieces(&world, names[0]), [2, 3, 4, 5, 6, 7].into());
}

/// The nodes `ids`, in the order of the pieces of `code` that each has.
fn in_order(code: &str, ids: &[u64]) -> Vec<(String, u64)> {
    let pieces = ids.iter().zip(0..);
    let pieces = pieces.map(|(id, at)| (format!("{code}.{at}"), *id));
    pieces.collect()
}

//= docs/storage.md#where-chunks-are-stored-in-a-bft-space
//# Each member then cuts its own piece, and deletes the whole chunk once all
//# members have theirs.
//= docs/storage.md#where-chunks-are-stored-in-a-bft-space
//# While a member is down, the whole chunks stay.
#[tokio::test]
async fn members_of_a_committee_cut_the_whole_into_a_piece_each() {
    let world = World::new();
    world.elect(&[1, 2, 3, 4]);
    let names = world.put(NOTES, "a", &[1]).await;
    let kept = || world.kept_parts(NOTES, names[0]);
    assert_eq!(world.keep(NOTES, names[0]), [1, 2, 3], "a quorum");
    // None lets go of the whole while one does not say that it has its piece.
    world.down(&[4]);
    assert_eq!(came(world.mend(1).await), [1, 0, 0, 1]);
    assert_eq!(world.keep(NOTES, names[0]), [1, 2, 3]);
    world.down(&[]);
    // The others cut theirs once asked. The last makes its own: were it handed
    // the whole, that might come after its piece, and stay.
    assert_eq!(came(world.mend(1).await), [0, 0, 0, 1]);
    assert_eq!(world.keep(NOTES, names[0]), [1, 2, 3]);
    assert_eq!(came(world.mend(4).await), [1, 0, 0, 0]);
    for id in 1..=3 {
        assert_eq!(came(world.mend(id).await), [0, 0, 1, 0], "node {id}");
    }
    assert_eq!(kept(), in_order("2+2", &[1, 2, 3, 4]));
    world.down(&[1, 2]);
    let to: ObjectKey = "a".parse().unwrap();
    let catalog = world.catalog(NOTES);
    let object = catalog.get(&bucket(), &to).await.unwrap();
    assert_eq!(object.size(), 1 << 20, "two are enough");
}

#[tokio::test]
async fn pieces_follow_a_committee_whose_members_change() {
    let world = World::new();
    world.elect(&[1, 2, 3, 4]);
    let names = world.put(NOTES, "a", &[1, 2]).await;
    for committee in [&[1, 2, 3, 4][..], &[2, 3, 4, 5], &[1, 2, 3, 5, 6, 7]] {
        world.elect(committee);
        for id in (1..=7).chain(1..=7) {
            let mended = world.mend(id).await;
            assert_eq!(mended.lacking(), 0, "node {id} of {committee:?}");
        }
        let code = if committee.len() == 4 { "2+2" } else { "4+2" };
        for name in &names {
            let kept = world.kept_parts(NOTES, *name);
            assert_eq!(kept, in_order(code, committee));
        }
    }
}

/// The nodes `ids`, each found so `count` times.
fn each(ids: &[u64], found: Audited, count: u64) -> Vec<(u64, Audited, u64)> {
    ids.iter().map(|id| (*id, found, count)).collect()
}

/// How many parts node `id` fails to show.
fn failing(doubts: &Doubts, id: u64) -> u64 {
    let failing = doubts.failing();
    failing.get(&NodeId::new(id)).copied().unwrap_or_default()
}

//= docs/storage.md#audits
//# Nodes check that the others still have their pieces.
#[tokio::test]
async fn keepers_show_each_other_that_they_have_their_pieces() {
    let world = World::new();
    world.seat(&[1, 2, 3, 4, 5, 6]);
    let _names = world.put(NOTES, "a", &[1, 2]).await;
    mend_all(&world).await;
    let mut doubts = Doubts::default();
    let kept = each(&[2, 3, 4, 5, 6], Audited::Kept, 2);
    assert_eq!(world.audit(1, 0, &mut doubts).await, kept);
    assert_eq!(world.audit(7, 0, &mut doubts).await, [], "it has none");
    assert_eq!(doubts.failing(), BTreeMap::new());
}

//= docs/storage.md#audits
//# A piece that could not be shown twice, a day or more apart, counts as
//# failing.
#[tokio::test]
async fn a_keeper_that_lost_a_piece_fails_unless_it_mends_it_within_a_day() {
    let world = World::new();
    world.seat(&[1, 2, 3, 4, 5, 6]);
    let names = world.put(NOTES, "a", &[1, 2]).await;
    mend_all(&world).await;
    world.lose_parts(3, names[1]);
    let mut doubts = Doubts::default();
    for (hours, fails) in [(0, 0), (23, 0), (24, 1), (25, 1)] {
        let found = world.audit(1, hours, &mut doubts).await;
        assert!(found.contains(&(3, Audited::Lacking, 1)), "{found:?}");
        assert!(found.contains(&(3, Audited::Kept, 1)), "{found:?}");
        assert_eq!(failing(&doubts, 3), fails, "after {hours} hours");
        assert_eq!(doubts.failing().len(), usize::try_from(fails).unwrap());
    }
    assert_eq!(world.mend(3).await.pulled(), 1);
    let found = world.audit(1, 26, &mut doubts).await;
    assert_eq!(found, each(&[2, 3, 4, 5, 6], Audited::Kept, 2));
    assert_eq!(doubts.failing(), BTreeMap::new(), "it has it again");
}

#[tokio::test]
async fn a_node_that_lies_fails_and_one_that_is_silent_does_not() {
    let world = World::new();
    world.seat(&[1, 2, 3, 4, 5, 6]);
    let names = world.put(NOTES, "a", &[1]).await;
    mend_all(&world).await;
    for id in [2, 3] {
        world.lose_parts(id, names[0]);
    }
    world.told().lying = nodes(&[2]);
    world.down(&[3]);
    let mut doubts = Doubts::default();
    for hours in [0, 24, 48] {
        let found = world.audit(1, hours, &mut doubts).await;
        assert!(found.contains(&(2, Audited::Wrong, 1)), "{found:?}");
        assert!(found.contains(&(3, Audited::Silent, 1)), "{found:?}");
    }
    assert_eq!(doubts.failing(), BTreeMap::from([(NodeId::new(2), 1)]));
    // What nothing names any more is no one's to keep.
    let to: ObjectKey = "a".parse().unwrap();
    world.catalog(NOTES).delete(&bucket(), &to).await.unwrap();
    assert_eq!(world.audit(1, 49, &mut doubts).await, []);
    assert_eq!(doubts.failing(), BTreeMap::new());
}

#[tokio::test]
async fn a_node_does_not_fail_what_others_are_to_keep_now() {
    let world = World::new();
    world.seat(&[1, 2, 3, 4, 5, 6]);
    let names = world.put(NOTES, "a", &[1]).await;
    mend_all(&world).await;
    world.lose_parts(6, names[0]);
    let mut doubts = Doubts::default();
    for hours in [0, 24] {
        let _found = world.audit(1, hours, &mut doubts).await;
    }
    assert_eq!(failing(&doubts, 6), 1);
    world.seat(&[1, 2, 3, 4, 5, 7]);
    let found = world.audit(1, 25, &mut doubts).await;
    assert!(found.contains(&(7, Audited::Lacking, 1)), "{found:?}");
    assert_eq!(found.iter().filter(|(id, ..)| *id == 6).count(), 0);
    assert_eq!(doubts.failing(), BTreeMap::new());
}

//= docs/storage.md#audits
//# Nodes check that the others still have their pieces.
#[tokio::test]
async fn members_of_a_committee_and_replicas_show_that_they_have_theirs() {
    let world = World::new();
    let names = world.put(NOTES, "a", &[1]).await;
    let _mended = world.mend(3).await;
    let mut doubts = Doubts::default();
    let kept = each(&[2, 3], Audited::Kept, 1);
    assert_eq!(world.audit(1, 0, &mut doubts).await, kept, "replicas");
    // One that has the whole still can tell the pieces of others, and they
    // whether it has its own.
    world.elect(&[1, 2, 3, 4]);
    world.down(&[4]);
    assert_eq!(came(world.mend(1).await), [1, 0, 0, 1]);
    world.down(&[]);
    let lacking = [(4, Audited::Lacking, 1)].to_vec();
    let found = world.audit(1, 0, &mut doubts).await;
    assert_eq!(found, [kept, lacking].concat());
    for id in [1, 4, 1, 2, 3] {
        let _each = world.mend(id).await;
    }
    assert_eq!(world.keep(NOTES, names[0]), Vec::<u64>::new());
    let shown = world.audit(4, 0, &mut doubts).await;
    assert_eq!(shown, each(&[1, 2, 3], Audited::Kept, 1));
}
