//! A shard's machine applying orders, and its images going from one
//! replica to another, in memory and in pages.

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::NodeLabel;
use oleaph_cft::{
    Chunk, Fast, FastId, Image as _, Imaged, Imaging as _, Index, Machine as _, Mark, Members,
    Position, Stage as _, Term,
};
use oleaph_graph::{AnyProperty, Bounds, Change, GlobalVertexId, PropertyValue, Roster, Spot, Vgp};
use oleaph_shard::{
    Applied, Epoch, Reading, Shard, ShardId, ShardState, ShardStateOn, SpaceId, Split,
};
use oleaph_storage::{
    Abort, Command, Deadline, End, Install, Lineup, Outcome, Revision, Span, Spans, Witness as _,
    WriteBatch,
};
use oleaph_watches::{Heard as WordsHeard, Holder, Number, Placed, Recorder, Reign, Seen};

use super::herald::testing::{Heard, install, logged, say};
use super::nursery::Start;
use super::{Birth, Following, Ground, Held, Heralds, Looked, Nursery, ShardImage, ShardMachine};
use crate::config::Drive;
use crate::layout::{Layout, Origin, Planted, Seed};
use crate::proposal::Proposal;
use crate::replica::cft::order::Order;
use crate::snapshot::{SnapshotBytes, SnapshotDir};
use crate::types::NodeId;
use crate::types::testing::peer;

mod changes;

const SHARD: ShardId = ShardId::new(4);

/// A replica's place, in memory or in pages.
#[derive(Clone, Copy)]
enum Keys {
    InMemory,
    InPages,
}

struct Replica {
    root: tempfile::TempDir,
    layout: Layout,
    nursery: Nursery,
    heralds: Heralds,
}

impl Replica {
    fn new(keys: Keys) -> Self {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        if matches!(keys, Keys::InPages) {
            layout.keep_in_pages(SHARD).unwrap();
        }
        std::fs::create_dir_all(layout.home(SHARD).log()).unwrap();
        Self {
            root,
            layout,
            nursery: Nursery::driven(Drive::Runtime),
            heralds: Heralds::default(),
        }
    }

    fn open(&self) -> ShardMachine {
        self.open_shard(SHARD)
    }

    fn open_shard(&self, shard: ShardId) -> ShardMachine {
        std::fs::create_dir_all(self.layout.home(shard).log()).unwrap();
        ShardMachine::open(
            Ground::new(
                self.layout.home(shard),
                self.nursery.clone(),
                self.heralds.clone(),
            ),
            shard,
        )
        .unwrap()
    }
}

fn put(key: &[u8]) -> Vec<u8> {
    order(Command::Kv(WriteBatch::new().put(key, key)))
}

fn order(command: Command) -> Vec<u8> {
    Order::Command(Proposal::new(command, Deadline::from_millis(1)).unwrap())
        .encode()
        .unwrap()
}

fn meet(id: u64) -> Vec<u8> {
    Order::Meet(NodeId::new(id), peer(id)).encode().unwrap()
}

/// What the machine holds: its keys, as a state in memory.
fn keys(machine: &ShardMachine) -> ShardState {
    machine.read(|state| state.to_memory().unwrap())
}

/// A machine that met n1 and n2 and applied `count` keys, at indexes 3
/// onwards.
fn filled(replica: &Replica, count: u8) -> ShardMachine {
    let mut machine = replica.open();
    assert!(machine.apply(Index::new(1), &meet(1)).is_ok());
    assert!(machine.apply(Index::new(2), &meet(2)).is_ok());
    for (index, key) in (3..).zip(0..count) {
        let index = Index::new(index);
        assert!(matches!(
            machine.apply(index, &put(&[key])),
            Ok(Applied::Data(_))
        ));
    }
    machine
}

#[test]
fn a_machine_applies_commands_and_learns_its_peers() {
    let replica = Replica::new(Keys::InMemory);
    let machine = filled(&replica, 3);
    assert_eq!(machine.applied(), Index::new(5));
    assert_eq!(
        machine.peers().into_keys().collect::<Vec<_>>(),
        vec![NodeId::new(1), NodeId::new(2)]
    );
    assert_eq!(keys(&machine).kv().len(), Ok(3), "three keys");
}

#[test]
fn the_keys_of_spans_handed_over_are_the_ones_held_inside() {
    let replica = Replica::new(Keys::InMemory);
    let machine = filled(&replica, 4);
    let spans = Spans::from(&Span::new([1], End::Before(vec![3])).unwrap());
    let found = machine.follow(Following::Keys, |state, _| {
        super::keys_in(state, &spans, Following::Keys)
    });
    assert_eq!(found.unwrap(), [[1], [2]]);
}

#[test]
fn the_keys_that_tell_of_words_are_looked_for_past_the_others() {
    let beside = |vgp: u8, rest: &[u8]| [&[0xFF, 0xFE, 0, 0, 0, vgp], rest].concat();
    let words = |vgp: u8, node: u8| beside(vgp, &[b'W', node]);
    let told = [words(1, 1), words(1, 2), words(1, 3), words(4, 1)];
    let others = [
        vec![7],
        vec![0xFF, 0, 1, b'a'],
        beside(1, b"R"),
        beside(2, b"X"),
    ];
    let replica = Replica::new(Keys::InMemory);
    let mut machine = replica.open();
    for (index, key) in (1..).zip(told.iter().chain(&others)) {
        assert!(machine.apply(Index::new(index), &put(key)).is_ok());
    }
    let all = Looked {
        keys: told.to_vec(),
        next: None,
    };
    assert_eq!(machine.words_in(&Span::FULL).unwrap(), all);
    let between = Span::new(words(1, 2), End::Before(words(4, 1))).unwrap();
    let [_, second, third, _] = told.clone();
    let within = vec![second, third];
    assert_eq!(machine.words_in(&between).unwrap().keys, within);
    let spans = Spans::from(&between);
    let handed = |state: &_| super::keys_in(state, &spans, Following::Words);
    assert_eq!(machine.read(handed).unwrap(), within);
    let one = machine.read(|state: &_| super::words_in(state, &Span::FULL, 1).unwrap());
    let begun = beside(1, b"W");
    assert_eq!((one.keys, one.next), (Vec::new(), Some(begun)), "one look");
    for most in 1..9 {
        let (mut found, mut span) = (Vec::new(), Span::FULL);
        for _ in 0..20 {
            let look = |state: &_| super::words_in(state, &span, most).unwrap();
            let Looked { keys, next } = machine.read(look);
            assert!(keys.len() <= most, "{most} at a time");
            found.extend(keys);
            let Some(next) = next else { break };
            span = Span::new(next, End::Unbounded).unwrap();
        }
        assert_eq!(found, told, "{most} at a time");
    }
}

#[test]
fn an_order_that_does_not_decode_fails_and_is_not_applied() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = replica.open();
    let id = FastId::new(1, 1);
    let unread = Fast::new(id, [b"k".to_vec()], vec![9]);
    assert!(machine.apply(Index::new(1), &[9]).is_err());
    assert!(machine.apply_fast(Index::new(1), &unread).is_err());
    assert_eq!(machine.applied(), Index::ZERO, "it waits to be read");
    assert!(!machine.holds(id));
}

#[test]
fn a_split_that_the_disk_fails_is_not_applied() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 4);
    let before = machine.applied();
    let seeds = replica.root.path().join("seeds");
    std::fs::remove_dir_all(&seeds).unwrap();
    std::fs::write(&seeds, "in the way").unwrap();
    let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
    assert!(applied.is_err(), "{applied:?}");
    assert_eq!(machine.applied(), before);
}

/// The members a split names for the new shard.
fn members() -> Members {
    let voters: BTreeSet<NodeId> = [1, 2].map(NodeId::new).into();
    Members::new(voters, BTreeSet::new())
}

/// A split at key 2 into `right`.
fn split(right: u64) -> Order {
    let split = Proposal::split(Split::new([2_u8], ShardId::new(right), Epoch::ZERO)).unwrap();
    Order::Split(Deadline::ZERO, split, members())
}

#[test]
fn a_split_sows_the_right_half_with_the_peers_and_the_members() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    replica.nursery.sown(ShardId::new(9)).unwrap();
    let seeds = replica.layout.seeds().unwrap();
    let [(id, Seed::Encoded)] = seeds.as_slice() else {
        panic!("one encoded seed: {seeds:?}")
    };
    let seed = &replica.layout.seed_snapshot(*id).unwrap();
    assert_eq!(*id, ShardId::new(9));
    let (held, right) = seed.decode::<Held>().unwrap();
    assert_eq!(held.applied, Index::new(7), "as of the split");
    assert_eq!(held.peers, machine.peers(), "with the shard's peers");
    let (founding, birth) = held.founding.unwrap();
    assert_eq!(birth, Birth::Split(SHARD), "it came of a split");
    assert_eq!(
        founding.last(),
        Position::new(Index::new(7), Term::ZERO),
        "its log starts after the split's index"
    );
    assert_eq!(
        founding.change(),
        Some((Index::new(7), &members())),
        "with the members the split named"
    );
    assert_eq!(
        machine.founding(),
        None,
        "this shard's log started long ago"
    );
    assert_eq!(right.kv().len(), Ok(2), "the keys from 2 on");
    assert_eq!(keys(&machine).kv().len(), Ok(2), "and this shard the rest");
}

#[test]
fn the_right_half_opens_as_the_split_left_it() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    assert!(
        machine
            .apply(Index::new(7), &split(9).encode().unwrap())
            .is_ok()
    );
    replica.nursery.sown(ShardId::new(9)).unwrap();
    let seeds = replica.layout.seeds().unwrap();
    let [(sown_id, Seed::Encoded)] = seeds.as_slice() else {
        panic!("one encoded seed: {seeds:?}")
    };
    let seed = &replica.layout.seed_snapshot(*sown_id).unwrap();
    let (held, sown) = seed.decode::<Held>().unwrap();
    // Mail may open it before its seed is planted: it holds nothing then,
    // and what the split kept waits.
    let early = replica.open_shard(ShardId::new(9));
    assert_eq!(early.applied(), Index::ZERO, "before any entry");
    let _planted = replica.layout.plant_snapshot(ShardId::new(9)).unwrap();
    let right = replica.open_shard(ShardId::new(9));
    assert_eq!(right.applied(), held.applied);
    assert_eq!(right.peers(), held.peers);
    assert_eq!(keys(&right), sown, "the state the seed holds");
    assert!(replica.nursery.take(ShardId::new(9)).is_none(), "taken");
    // Opened again, it has only its home to open on: the seed, planted.
    let again = replica.open_shard(ShardId::new(9));
    assert_eq!(keys(&again), sown);
}

#[test]
fn a_forgotten_right_half_opens_on_its_home_alone() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    assert!(
        machine
            .apply(Index::new(7), &split(9).encode().unwrap())
            .is_ok()
    );
    replica.nursery.forget(ShardId::new(9));
    let right = replica.open_shard(ShardId::new(9));
    assert_eq!(keys(&right).kv().len(), Ok(0), "its home holds no snapshot");
}

#[test]
fn a_right_half_in_memory_is_kept_until_it_is_taken() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    assert!(
        machine
            .apply(Index::new(7), &split(9).encode().unwrap())
            .is_ok()
    );
    let right = ShardId::new(9);
    let Some(Start::InMemory(first)) = replica.nursery.take(right) else {
        panic!("not kept in memory");
    };
    let (held, state) = *first;
    assert_eq!(held.applied, Index::new(7));
    assert!(state.kv().len().unwrap() > 0, "what the split gave it");
    assert!(replica.nursery.take(right).is_none(), "taken");
}

#[test]
fn a_right_half_whose_home_is_in_pages_does_not_open_on_the_one_in_memory() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    assert!(
        machine
            .apply(Index::new(7), &split(9).encode().unwrap())
            .is_ok()
    );
    let right = ShardId::new(9);
    replica.layout.keep_in_pages(right).unwrap();
    let _early = replica.open_shard(right);
    assert!(replica.nursery.take(right).is_none(), "forgotten");
}

#[test]
fn a_right_half_in_pages_is_planted_with_its_checkpoint() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 4);
    let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    let shard = ShardId::new(9);
    let seeds = replica.layout.seeds().unwrap();
    assert_eq!(seeds, [(shard, Seed::Paged)], "no store plants it: at once");
    let home = replica.layout.home(shard);
    let early = replica.nursery.take_for(shard, &home);
    assert!(early.is_none(), "its pages are not in the home yet");
    assert_eq!(replica.nursery.plant_pages(shard).unwrap(), Planted::Moved);
    assert_eq!(replica.nursery.plant_pages(shard).unwrap(), Planted::Held);
    let mut right = replica.open_shard(shard);
    assert!(replica.nursery.take(shard).is_none(), "it took the state");
    assert_eq!(right.applied(), Index::new(7));
    assert!(right.apply(Index::new(8), &put(&[5])).is_ok());
    let _image = right.image(Index::new(8)).unwrap();
    drop(right);
    let again = replica.open_shard(shard);
    assert_eq!(
        again.applied(),
        Index::new(8),
        "it checkpoints where it went"
    );
    assert_eq!(keys(&again).kv().len(), Ok(3), "from 2 on, and the one put");
}

#[test]
fn a_split_that_applies_again_makes_no_seed_for_a_home_with_a_state() {
    let replica = Replica::new(Keys::InPages);
    let shard = ShardId::new(9);
    let split_off = || {
        let mut machine = filled(&replica, 4);
        let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
        assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    };
    split_off();
    assert_eq!(replica.nursery.plant_pages(shard).unwrap(), Planted::Moved);
    replica.nursery.forget(shard);
    split_off();
    assert_eq!(replica.layout.seeds().unwrap(), [], "it needs none");
}

/// Sends `from`'s image at its applied index to `to`, chunk by chunk.
fn send(from: &mut ShardMachine, to: &mut ShardMachine) {
    let at = from.applied();
    let image = from.image(at).unwrap();
    let mut stage = to.stage(image.size(), at).unwrap();
    for (after, chunk) in chunks(&image) {
        stage.put(&after, &chunk).unwrap();
    }
    to.restore(stage, at).unwrap();
}

fn an_image_goes_from_one_replica_to_another(from: Keys, to: Keys) {
    let leader = Replica::new(from);
    let follower = Replica::new(to);
    let mut sent = filled(&leader, 40);
    let mut taken = follower.open();
    send(&mut sent, &mut taken);
    assert_eq!(taken.applied(), sent.applied(), "as far in the log");
    assert_eq!(taken.peers(), sent.peers(), "the same peers");
    assert_eq!(keys(&taken), keys(&sent), "the same keys");
    drop(taken);
    let again = follower.open();
    assert_eq!(again.applied(), sent.applied(), "and it opens there again");
    assert_eq!(keys(&again), keys(&sent));
}

#[test]
fn an_image_in_memory_goes_into_memory() {
    an_image_goes_from_one_replica_to_another(Keys::InMemory, Keys::InMemory);
}

#[test]
fn an_image_in_pages_goes_into_pages() {
    an_image_goes_from_one_replica_to_another(Keys::InPages, Keys::InPages);
}

#[test]
fn an_image_crosses_from_memory_to_pages_and_back() {
    an_image_goes_from_one_replica_to_another(Keys::InMemory, Keys::InPages);
    an_image_goes_from_one_replica_to_another(Keys::InPages, Keys::InMemory);
}

#[test]
fn an_image_is_durable_once_taken() {
    for place in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(place);
        let mut machine = filled(&replica, 5);
        let at = machine.applied();
        let _image = machine.image(at).unwrap();
        drop(machine);
        let again = replica.open();
        assert_eq!(again.applied(), at, "it opens where the image was");
        assert_eq!(keys(&again).kv().len(), Ok(5));
        let stored = SnapshotDir::open(&replica.layout.home(SHARD).snapshot())
            .unwrap()
            .bytes()
            .unwrap();
        match place {
            Keys::InMemory => {
                let (held, _) = stored.unwrap().decode::<Held>().unwrap();
                assert_eq!(held.applied, at, "stored as an encoded image");
            }
            Keys::InPages => assert_eq!(stored, None, "its pages hold it"),
        }
    }
}

/// Every chunk of `image` in `span`, in order, with what it comes after.
fn within(image: &ShardImage, span: &oleaph_cft::Span) -> Vec<(Mark, Chunk)> {
    let mut chunks = Vec::new();
    let (mut after, until) = (span.after().clone(), span.until().cloned());
    while let Some(chunk) = image
        .first(&oleaph_cft::Span::new(after.clone(), until.clone()))
        .unwrap()
    {
        assert!(*chunk.end() > after, "it goes on");
        let next = chunk.end().clone();
        chunks.push((std::mem::replace(&mut after, next), chunk));
    }
    chunks
}

/// Every chunk of `image`, in order.
fn chunks(image: &ShardImage) -> Vec<(Mark, Chunk)> {
    within(image, &oleaph_cft::Span::new(Mark::START, None))
}

/// A large image goes into pages, also where the replica kept its keys in
/// memory, or had begun on a small one there.
#[test]
fn a_large_image_goes_into_pages_whatever_the_replica_had() {
    const MOST: u64 = 64 << 20;
    for (first, second) in [(MOST + 1, MOST + 1), (MOST, MOST + 1), (MOST, MOST)] {
        let (leader, follower) = (Replica::new(Keys::InPages), Replica::new(Keys::InMemory));
        let mut sent = filled(&leader, 40);
        let mut taken = filled(&follower, 3);
        let _stored = taken.image(taken.applied()).unwrap();
        let at = sent.applied();
        let image = sent.image(at).unwrap();
        let mut stage = taken.stage(first, at).unwrap();
        for (after, chunk) in chunks(&image) {
            stage.put(&after, &chunk).unwrap();
        }
        let stays = stage.begin(second).unwrap();
        assert_eq!(stays == Mark::START, first < second, "it starts again");
        for (after, chunk) in chunks(&image) {
            stage.put(&after, &chunk).unwrap();
        }
        taken.restore(stage, at).unwrap();
        assert_eq!(keys(&taken), keys(&sent), "the same keys");
        let pages = follower.layout.home(SHARD).pages();
        assert_eq!(pages.is_dir(), second > MOST, "where it went");
        drop(taken);
        let mut again = follower.open();
        assert_eq!(again.applied(), at, "it opens where the image was");
        assert_eq!(keys(&again), keys(&sent));
        assert!(again.apply(Index::new(at.get() + 1), &put(&[99])).is_ok());
    }
}

/// A newer image takes the place of an older one that is in but for its last
/// chunk, its spans in any order.
#[test]
fn an_image_comes_in_over_part_of_an_older_one() {
    let ways = [Keys::InMemory, Keys::InPages];
    for (from, to) in ways.into_iter().flat_map(|from| ways.map(|to| (from, to))) {
        let (leader, follower) = (Replica::new(from), Replica::new(to));
        let mut sent = filled(&leader, 40);
        let mut taken = follower.open();
        large(&mut sent, 100..112);
        let older = sent.image(sent.applied()).unwrap();
        let mut stage = taken.stage(0, sent.applied()).unwrap();
        assert_eq!(stage.begin(0).unwrap(), Mark::START, "nothing is in");
        let (_, most) = chunks(&older)
            .split_last()
            .map(|(l, m)| (l.clone(), m.to_vec()))
            .unwrap();
        for (after, chunk) in most {
            stage.put(&after, &chunk).unwrap();
        }
        large(&mut sent, 105..115);
        let at = sent.applied();
        let newer = sent.image(at).unwrap();
        let stays = stage.begin(0).unwrap();
        assert!(stays > most_key(), "the keys stay");
        let parts = newer.parts(3).unwrap();
        assert_eq!(parts.is_empty(), matches!(from, Keys::InMemory));
        let mut chunks = chunks(&newer).into_iter();
        let (_, head) = chunks.next().unwrap();
        stage.put(&Mark::START, &head).unwrap();
        let starts = std::iter::once(head.end().clone()).chain(parts.clone());
        let ends = parts.iter().cloned().map(Some).chain([None]);
        let spans: Vec<_> = starts.zip(ends).collect();
        for (start, until) in spans.into_iter().rev() {
            let mut last = start.clone();
            let span = oleaph_cft::Span::new(start, until.clone());
            for (after, chunk) in within(&newer, &span) {
                stage.put(&after, &chunk).unwrap();
                last = chunk.end().clone();
            }
            stage.clear(&oleaph_cft::Span::new(last, until)).unwrap();
        }
        taken.restore(stage, at).unwrap();
        assert_eq!(taken.applied(), at);
        assert_eq!(keys(&taken), keys(&sent), "the same keys");
    }
}

/// A stage has nothing any more where an image has nothing.
#[test]
fn what_an_image_lacks_goes_from_the_stage() {
    for to in [Keys::InMemory, Keys::InPages] {
        let (leader, follower) = (Replica::new(Keys::InMemory), Replica::new(to));
        let mut sent = filled(&leader, 3);
        let at = sent.applied();
        let image = sent.image(at).unwrap();
        let mut taken = follower.open();
        let mut stage = taken.stage(0, at).unwrap();
        for (after, chunk) in chunks(&image) {
            stage.put(&after, &chunk).unwrap();
        }
        let (_, head) = &chunks(&image)[0];
        let rest = oleaph_cft::Span::new(head.end().clone(), None);
        stage.clear(&rest).unwrap();
        taken.restore(stage, at).unwrap();
        assert_eq!(keys(&taken).kv().len(), Ok(0));
    }
}

/// An image is of the state as it was held, whatever applies before it is
/// taken.
#[test]
fn an_image_is_of_when_it_was_held() {
    for place in [Keys::InMemory, Keys::InPages] {
        let (leader, follower) = (Replica::new(place), Replica::new(place));
        let mut machine = filled(&leader, 3);
        let (at, then) = (machine.applied(), keys(&machine));
        let held = machine.hold(at).unwrap();
        assert!(machine.apply(at.next().unwrap(), &put(b"later")).is_ok());
        let Imaged::At(of, image) = held.take().unwrap() else {
            panic!("nothing newer was kept")
        };
        assert_eq!(of, at);
        let mut taken = follower.open();
        let mut stage = taken.stage(0, at).unwrap();
        for (after, chunk) in chunks(&image) {
            stage.put(&after, &chunk).unwrap();
        }
        taken.restore(stage, at).unwrap();
        assert_eq!(keys(&taken), then);
    }
}

/// Pages that lie elsewhere still as an image of them is held are in the home
/// once it is taken, whether they moved there before or not.
#[test]
fn an_image_of_pages_that_lie_elsewhere_brings_them_home() {
    for seeded in [Seeded::Before, Seeded::Never] {
        let replica = Replica::new(Keys::InPages);
        let mut left = filled(&replica, 4);
        let _files = left.image(Index::new(6)).unwrap();
        let _left = split_unseeded_off(&replica, left);
        let shard = ShardId::new(9);
        let home = replica.layout.home(shard);
        let mut right = replica.open_shard(shard);
        assert!(right.apply(Index::new(8), &put(&[5])).is_ok());
        let held = right.hold(Index::new(8)).unwrap();
        if matches!(seeded, Seeded::Before) {
            replica.nursery.sown(shard).unwrap();
            right.seed().unwrap();
        }
        assert!(matches!(held.take().unwrap(), Imaged::At(..)));
        assert!(home.holds_state() && !home.is_unseeded());
        let now = keys(&right);
        drop(right);
        let again = replica.open_shard(shard);
        assert_eq!(again.applied(), Index::new(8));
        assert_eq!(keys(&again), now);
    }
}

/// Whether the seed of a half was planted before an image of it was taken.
#[derive(Clone, Copy)]
enum Seeded {
    Before,
    Never,
}

/// Writes `keys`, each with a value of its own of 1 MiB.
fn large(machine: &mut ShardMachine, keys: std::ops::Range<u8>) {
    for key in keys {
        let at = machine.applied().next().unwrap();
        let batch = WriteBatch::new().put(vec![key], vec![key; 1 << 20]);
        assert!(machine.apply(at, &order(Command::Kv(batch))).is_ok());
    }
}

/// A replica that stops while an image comes in goes on with what its pages
/// were checkpointed with, for as long as it needs that.
#[test]
fn a_replica_that_opens_again_goes_on_with_the_image_it_was_sent() {
    let leader = Replica::new(Keys::InPages);
    let mut sent = filled(&leader, 4);
    large(&mut sent, 100..170);
    let (older, at) = (sent.image(sent.applied()).unwrap(), sent.applied());
    large(&mut sent, 105..108);
    let newer = sent.image(sent.applied()).unwrap();
    let cut = chunks(&newer);
    for to in [Keys::InMemory, Keys::InPages] {
        let follower = Replica::new(to);
        let incoming = follower.layout.home(SHARD).incoming();
        let begin = || {
            let mut stage = follower.open().stage(older.size(), at).unwrap();
            for (after, chunk) in chunks(&older).iter().take(70) {
                stage.put(after, chunk).unwrap();
            }
        };
        // What is there of `cut`, once its first chunk is in.
        let there = |stage: &mut super::ShardStage| {
            let (_, head) = &cut[0];
            stage.put(&Mark::START, head).unwrap();
            let found = cut[1..].iter().filter(|(after, chunk)| {
                let next = oleaph_cft::Span::new(after.clone(), None);
                stage.first(&next).unwrap().as_ref() == Some(chunk)
            });
            found.count()
        };

        begin();
        assert!(follower.open().applied() < at, "only some of it is in");
        let mut taken = follower.open();
        let _before = taken.image(Index::new(at.get() - 1)).unwrap();
        let mut stage = taken.stage(newer.size(), sent.applied()).unwrap();
        let found = there(&mut stage);
        assert!((55..cut.len() - 4).contains(&found), "{found} of them");
        for (after, chunk) in &cut[1..] {
            stage.put(after, chunk).unwrap();
        }
        taken.restore(stage, sent.applied()).unwrap();
        assert_eq!(keys(&taken), keys(&sent), "the same keys");
        assert!(!incoming.exists(), "it took its place");
        drop(taken);

        begin();
        let sooner = Index::new(at.get() - 1);
        let mut other = follower.open().stage(older.size(), sooner).unwrap();
        assert_eq!(there(&mut other), 0, "what is there goes further");
        assert!(incoming.exists());
        other.discard().unwrap();
        assert!(!incoming.exists(), "let go");
    }
}

/// What is left of an image goes once the replica holds the log as far, or
/// when it does not read.
#[test]
fn what_is_left_of_an_image_goes_when_it_is_of_no_use() {
    let leader = Replica::new(Keys::InPages);
    let mut sent = filled(&leader, 4);
    large(&mut sent, 100..170);
    let (image, at) = (sent.image(sent.applied()).unwrap(), sent.applied());
    let follower = Replica::new(Keys::InPages);
    let incoming = follower.layout.home(SHARD).incoming();
    let begin = |most: usize| {
        let mut stage = follower.open().stage(image.size(), at).unwrap();
        for (after, chunk) in chunks(&image).iter().take(most) {
            stage.put(after, chunk).unwrap();
        }
    };
    begin(70);
    let mut taken = follower.open();
    let _sooner = taken.image(Index::new(at.get() - 1)).unwrap();
    assert!(incoming.exists(), "the image may come again");
    let _as_far = taken.image(at).unwrap();
    assert!(!incoming.exists());
    drop(taken);

    begin(3);
    assert!(incoming.exists());
    let _opened = follower.open();
    assert!(!incoming.exists(), "it was never checkpointed");

    begin(70);
    let mut stage = follower.open().stage(image.size(), at).unwrap();
    let (_, head) = &chunks(&image)[0];
    stage.put(&Mark::START, head).unwrap();
    let stray = Chunk::new(most_key(), vec![1, 2, 3]);
    assert!(stage.put(head.end(), &stray).is_err());
    assert!(!incoming.exists(), "it starts anew when it opens again");
}

/// A mark past every key's.
fn most_key() -> Mark {
    Mark::new(oleaph_shard::Mark::Key(vec![0xff; 40]).to_bytes())
}

/// What an image is said to take is about what its chunks do.
#[test]
fn an_image_tells_its_size() {
    for place in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(place);
        let mut machine = filled(&replica, 200);
        let image = machine.image(machine.applied()).unwrap();
        let chunks = chunks(&image);
        let bytes: usize = chunks.iter().map(|(_, chunk)| chunk.bytes().len()).sum();
        let bytes = u64::try_from(bytes).unwrap();
        let size = image.size();
        assert!(
            (bytes >> 1..=bytes << 1).contains(&size),
            "{size} of {bytes}"
        );
        assert_eq!(image.parts(8).unwrap(), [], "too few to part");
    }
}

/// A chunk is in a span that ends where it does.
#[test]
fn a_chunk_of_an_image_ends_in_its_span() {
    for place in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(place);
        let mut machine = filled(&replica, 3);
        let image = machine.image(machine.applied()).unwrap();
        let chunks = chunks(&image);
        assert!(chunks.len() > 1, "its head and its keys");
        for (after, chunk) in chunks {
            let span = oleaph_cft::Span::new(after, Some(chunk.end().clone()));
            let found = image.first(&span).unwrap();
            assert_eq!(found.as_ref(), Some(&chunk));
        }
    }
}

#[test]
fn an_image_still_reads_once_a_newer_one_took_its_file() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 3);
    let at = machine.applied();
    let older = machine.image(at).unwrap();
    let before = chunks(&older);
    assert!(before.len() > 1, "its meta and its state's chunks");
    let at = Index::new(at.get() + 1);
    assert!(machine.apply(at, &put(b"later")).is_ok());
    let newer = machine.image(at).unwrap();
    assert_eq!(chunks(&older), before, "a follower may still fetch it");
    assert_ne!(chunks(&newer), before);
}

#[test]
fn an_image_taken_late_does_not_replace_a_newer_one() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 3);
    let at = machine.applied();
    let late = machine.hold(at).unwrap();
    let at = Index::new(at.get() + 1);
    assert!(machine.apply(at, &put(b"later")).is_ok());
    let _newer = machine.image(at).unwrap();
    assert!(matches!(late.take().unwrap(), Imaged::Overtaken));
    let dir = replica.layout.home(SHARD).snapshot();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no draft left");
    let stored = SnapshotDir::open(&dir).unwrap().bytes().unwrap().unwrap();
    assert_eq!(stored.decode::<Held>().unwrap().0.applied, at);
}

#[test]
fn an_image_is_only_of_where_the_machine_is() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 2);
    assert!(machine.image(Index::new(1)).is_err(), "an older index");
}

#[test]
fn an_image_past_the_last_command_holds_the_log_up_to_there() {
    for place in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(place);
        let mut machine = filled(&replica, 2);
        // Blanks and changes of members came after the last command.
        let later = Index::new(machine.applied().get() + 2);
        let _image = machine.image(later).unwrap();
        assert_eq!(machine.applied(), later, "it holds the log up to there");
        drop(machine);
        assert_eq!(replica.open().applied(), later, "and opens there");
    }
}

#[test]
fn a_stage_restores_only_the_index_its_image_holds() {
    let leader = Replica::new(Keys::InMemory);
    let follower = Replica::new(Keys::InMemory);
    let mut sent = filled(&leader, 3);
    let at = sent.applied();
    let image = sent.image(at).unwrap();
    let mut taken = follower.open();
    let mut stage = taken.stage(0, at).unwrap();
    for (after, chunk) in chunks(&image) {
        stage.put(&after, &chunk).unwrap();
    }
    let later = Index::new(at.get() + 1);
    assert!(taken.restore(stage, later).is_err(), "another index");
    let empty = taken.stage(0, at).unwrap();
    assert!(taken.restore(empty, at).is_err(), "no chunk came");
}

#[test]
fn a_stage_refuses_a_first_chunk_that_is_no_meta() {
    let follower = Replica::new(Keys::InMemory);
    let mut taken = follower.open();
    let mut stage = taken.stage(0, Index::new(1)).unwrap();
    let chunk = Chunk::new(most_key(), vec![1, 2, 3]);
    assert!(stage.put(&Mark::START, &chunk).is_err());
}

#[test]
fn held_reads_back_as_written() {
    let peers = [(NodeId::new(1), peer(1)), (NodeId::new(3), peer(3))];
    let mut gates = super::Gates::default();
    let _new = gates.admit(FastId::new(2, 7));
    let mut pledge = super::Pledge::new();
    pledge.raise(Deadline::from_millis(8));
    let unfounded = Held {
        applied: Index::new(9),
        term: Term::new(3),
        change: Some((Index::new(2), members())),
        peers: peers.clone().into(),
        founding: None,
        gates,
        pledge,
    };
    let founded = Held::founding(Index::new(4), members(), peers.into());
    for held in [unfounded, founded] {
        let mut out = Vec::new();
        crate::snapshot::codec::Meta::put(&held, &mut out);
        let mut reader = oleaph_codec::Reader::new(&out);
        assert_eq!(
            <Held as crate::snapshot::codec::Meta>::read(&mut reader).unwrap(),
            held
        );
    }
}

#[test]
fn held_with_a_founding_mark_no_writer_writes_is_refused() {
    let mut out = Vec::new();
    crate::snapshot::codec::Meta::put(&Held::default(), &mut out);
    // The mark comes before the gates, which are a count of none, and the
    // pledge, three numbers, when no base follows.
    let mark = out.len() - 5 - 24;
    out[mark] = 7;
    let mut reader = oleaph_codec::Reader::new(&out);
    assert_eq!(
        <Held as crate::snapshot::codec::Meta>::read(&mut reader),
        Err(oleaph_codec::DecodeError::Tag(7))
    );
}

#[test]
fn a_replica_that_holds_nothing_opens_as_its_whole_shard_empty() {
    let replica = Replica::new(Keys::InMemory);
    let machine = replica.open();
    assert_eq!(machine.applied(), Index::ZERO);
    assert_eq!(
        keys(&machine),
        crate::keys::founded(Shard::whole(SpaceId::DEFAULT, SHARD))
    );
}

#[test]
fn pages_open_at_their_checkpoint_rather_than_an_older_stored_image() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 5);
    let checkpoint = machine.applied();
    let _image = machine.image(checkpoint).unwrap();
    drop(machine);
    let snapshots = SnapshotDir::open(&replica.layout.home(SHARD).snapshot()).unwrap();
    // As a crash leaves it between the checkpoint and the removal.
    let held = Held {
        applied: Index::new(3),
        ..Held::default()
    };
    let state = crate::keys::empty(SHARD);
    snapshots
        .store(&SnapshotBytes::encode(&held, &state).unwrap())
        .unwrap();
    let opened = replica.open();
    assert_eq!(opened.applied(), checkpoint, "at the checkpoint");
    assert_eq!(keys(&opened).kv().len(), Ok(5));
}

#[test]
fn pages_that_take_an_image_drop_the_one_stored_before() {
    let leader = Replica::new(Keys::InMemory);
    let follower = Replica::new(Keys::InPages);
    // A seed stored before, as a founding or a split stores one.
    let snapshots = SnapshotDir::open(&follower.layout.home(SHARD).snapshot()).unwrap();
    let seed = Held::founding(Index::new(1), members(), std::collections::BTreeMap::new());
    snapshots
        .store(&SnapshotBytes::encode(&seed, &crate::keys::empty(SHARD)).unwrap())
        .unwrap();
    let mut sent = filled(&leader, 4);
    let mut taken = follower.open();
    send(&mut sent, &mut taken);
    assert_eq!(snapshots.bytes().unwrap(), None, "its pages hold the image");
}

/// The write `id` on the fast path of `command`.
fn fast_of(id: FastId, command: &[u8]) -> Fast {
    Fast::new(id, [], command.to_vec())
}

#[test]
fn a_write_on_the_fast_path_applies_once_and_its_image_tells_it_held() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let id = FastId::new(4, 1);
    assert!(!machine.holds(id));
    assert!(
        machine
            .apply_fast(Index::new(3), &fast_of(id, &put(b"a")))
            .is_ok()
    );
    assert!(machine.holds(id));
    assert!(machine.apply(Index::new(4), &put(b"b")).is_ok());
    // A new leader that held it in its snapshot alone took it back.
    assert!(
        machine
            .apply_fast(Index::new(5), &fast_of(id, &put(b"c")))
            .is_ok()
    );
    assert_eq!(
        machine.applied(),
        Index::new(5),
        "applied as far as the log"
    );
    assert_eq!(keys(&machine).kv().len(), Ok(2), "the second time, nothing");
    let follower = Replica::new(Keys::InMemory);
    let mut taken = follower.open();
    send(&mut machine, &mut taken);
    assert!(taken.holds(id), "its image says it holds the write");
}

#[test]
fn a_write_on_the_fast_path_that_changed_nothing_is_not_held() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let applied = machine.apply(Index::new(3), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    let id = FastId::new(4, 1);
    let outside = machine.apply_fast(Index::new(4), &fast_of(id, &put(&[5])));
    assert!(
        matches!(outside, Ok(Applied::Misrouted(_))),
        "the shard no longer holds the key: {outside:?}"
    );
    assert!(!machine.holds(id), "it changed nothing, so it is not held");
    let inside = machine.apply_fast(Index::new(5), &fast_of(id, &put(&[1])));
    assert!(
        matches!(inside, Ok(Applied::Data(_))),
        "coming again, it applies: {inside:?}"
    );
    assert!(machine.holds(id), "and is held");
    assert_eq!(keys(&machine).kv().len(), Ok(1));
}

#[test]
fn a_write_given_up_on_never_applies_after_a_later_one() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let (given_up, later) = (FastId::new(4, 1), FastId::new(4, 2));
    let after =
        fast_of(later, &put(b"b")).giving_up(std::iter::once(1).collect::<oleaph_cft::GivenUp>());
    assert!(machine.apply_fast(Index::new(3), &after).is_ok());
    assert!(machine.holds(given_up), "held once a later write applied");
    // A new leader took it back from the witnesses' records.
    assert!(matches!(
        machine.apply_fast(Index::new(4), &fast_of(given_up, &put(b"a"))),
        Ok(Applied::Data(Outcome::Aborted(Abort::Withheld)))
    ));
    assert_eq!(keys(&machine).kv().len(), Ok(1), "it changed nothing");
}

#[test]
fn a_write_a_leader_dropped_never_applies() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let dropped = FastId::new(4, 1);
    machine.withhold(Index::new(3), dropped);
    assert_eq!(machine.applied(), Index::new(3), "it holds the log so far");
    assert!(machine.holds(dropped), "held once the drop applied");
    assert!(matches!(
        machine.apply_fast(Index::new(4), &fast_of(dropped, &put(b"a"))),
        Ok(Applied::Data(Outcome::Aborted(Abort::Withheld)))
    ));
    assert_eq!(keys(&machine).kv().len(), Ok(0), "it changed nothing");
    let applied = fast_of(FastId::new(4, 2), &put(b"b"));
    assert!(machine.apply_fast(Index::new(5), &applied).is_ok());
    assert!(
        matches!(
            machine.apply_fast(Index::new(6), &applied),
            Ok(Applied::Data(Outcome::Committed(_)))
        ),
        "a write applied before, again"
    );
}

#[test]
fn a_split_on_threads_writes_its_seed_aside_and_plants_it_once_written() {
    let mut replica = Replica::new(Keys::InMemory);
    replica.nursery = Nursery::driven(Drive::Threads);
    let (tell, told) = std::sync::mpsc::channel();
    replica.nursery.planting(move || tell.send(()).unwrap());
    let mut machine = filled(&replica, 4);
    let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    // The image past the split waits for the seed, which its log sows.
    let _image = machine.image(Index::new(7)).unwrap();
    assert!(!replica.nursery.sowing(ShardId::new(9)), "written first");
    told.recv().unwrap();
    let seeds = replica.layout.seeds().unwrap();
    let [(sown_id, Seed::Encoded)] = seeds.as_slice() else {
        panic!("one encoded seed: {seeds:?}")
    };
    let seed = &replica.layout.seed_snapshot(*sown_id).unwrap();
    let (held, sown) = seed.decode::<Held>().unwrap();
    assert_eq!(held.applied, Index::new(7), "as of the split");
    let _planted = replica.layout.plant_snapshot(ShardId::new(9)).unwrap();
    let right = replica.open_shard(ShardId::new(9));
    assert_eq!(keys(&right), sown, "the state the seed holds");
}

/// Splits shard 9 off a machine of four keys that a store plants, whose seed
/// waits to be written, and has the new shard's home say so.
fn split_unseeded(replica: &Replica) -> ShardMachine {
    split_unseeded_off(replica, filled(replica, 4))
}

/// As [`split_unseeded`], off `machine`.
fn split_unseeded_off(replica: &Replica, mut machine: ShardMachine) -> ShardMachine {
    replica.nursery.planting(|| ());
    let applied = machine.apply(Index::new(7), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    let right = ShardId::new(9);
    let origin = Origin::new(SHARD, Index::new(7));
    assert_eq!(replica.nursery.unseeded(), [], "the disk may lose it");
    machine.retained(Index::new(7));
    let unseeded = replica.nursery.unseeded();
    assert_eq!(unseeded, [(right, origin)], "its seed waits");
    assert!(replica.layout.seed_snapshot(right).is_none(), "not written");
    std::fs::create_dir_all(replica.layout.home(right).log()).unwrap();
    replica.layout.home(right).unseeded(origin).unwrap();
    machine
}

#[test]
fn the_right_half_opens_before_its_seed_is_written() {
    for (kept, seeded) in [(Keys::InMemory, 7), (Keys::InPages, 8)] {
        let replica = Replica::new(kept);
        let _left = split_unseeded(&replica);
        let shard = ShardId::new(9);
        let home = replica.layout.home(shard);
        let mut right = replica.open_shard(shard);
        assert_eq!(keys(&right).kv().len(), Ok(2), "the keys from 2 on");
        assert_eq!(replica.nursery.unseeded(), [], "it took the state");
        assert!(replica.nursery.sowing(shard), "the seed waits still");
        assert!(right.apply(Index::new(8), &put(&[5])).is_ok(), "it goes on");
        assert!(home.lacks_state(), "a crash would leave it without");
        replica.nursery.sown(shard).unwrap();
        right.seed().unwrap();
        assert!(!home.is_unseeded(), "it has a state of its own");
        drop(right);
        let again = replica.open_shard(shard);
        let at = again.applied();
        assert_eq!(at, Index::new(seeded), "a copy as of the split, or itself");
    }
}

#[test]
fn a_right_half_opens_early_only_where_its_home_has_room_for_it() {
    let replica = Replica::new(Keys::InMemory);
    let _left = split_unseeded(&replica);
    let shard = ShardId::new(9);
    let home = replica.layout.home(shard);
    assert!(replica.nursery.opens(shard, &home));
    let other = ShardId::new(10);
    let empty = replica.layout.home(other);
    assert!(!replica.nursery.opens(other, &empty), "none is kept for it");
    replica.layout.keep_in_pages(shard).unwrap();
    assert!(
        !replica.nursery.opens(shard, &home),
        "it waits for its seed"
    );
}

#[test]
fn an_image_of_its_own_stands_in_for_a_seed_not_written_yet() {
    for kept in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(kept);
        let _left = split_unseeded(&replica);
        let shard = ShardId::new(9);
        let mut right = replica.open_shard(shard);
        assert!(right.apply(Index::new(8), &put(&[5])).is_ok());
        let _image = right.image(Index::new(8)).unwrap();
        let home = replica.layout.home(shard);
        assert!(home.holds_state() && !home.is_unseeded(), "it has a state");
        assert!(right.apply(Index::new(9), &put(&[6])).is_ok());
        replica.nursery.sown(shard).unwrap();
        right.seed().unwrap();
        drop(right);
        let again = replica.open_shard(shard);
        assert_eq!(again.applied(), Index::new(8), "not another seed");
    }
}

/// A split asked for twice is refused the second time, and one applied twice
/// before the first one's half has its seed fails: neither takes the files of
/// that half away.
#[test]
fn a_split_asked_for_again_leaves_the_half_not_seeded_yet_alone() {
    let replica = Replica::new(Keys::InPages);
    let mut left = filled(&replica, 4);
    let _files = left.image(Index::new(6)).unwrap();
    let mut left = split_unseeded_off(&replica, left);
    let shard = ShardId::new(9);
    let right = replica.open_shard(shard);
    let again = split(9).encode().unwrap();
    let refused = left.apply(Index::new(8), &again);
    assert!(
        matches!(refused, Ok(ref applied) if !matches!(applied, Applied::Split(_))),
        "{refused:?}"
    );
    drop(left);
    let mut left_again = replica.open();
    assert_eq!(left_again.applied(), Index::new(6), "before the split");
    let twice = left_again.apply(Index::new(7), &again);
    assert!(twice.is_err(), "{twice:?}");
    replica.nursery.sown(shard).unwrap();
    right.seed().unwrap();
    drop(right);
    let kept = replica.open_shard(shard);
    assert_eq!(keys(&kept).kv().len(), Ok(2), "the keys from 2 on");
}

/// The shard that a split makes may split before its own seed is written: a
/// checkpoint of it past that split waits for the seed of the third.
#[test]
fn the_right_half_splits_before_its_seed_is_written() {
    for kept in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(kept);
        let mut left = split_unseeded(&replica);
        let (shard, third) = (ShardId::new(9), ShardId::new(10));
        let mut right = replica.open_shard(shard);
        let again = Split::new([3_u8], third, right.read(|state| state.shard().epoch()));
        let again = Order::Split(Deadline::ZERO, Proposal::split(again).unwrap(), members());
        let applied = right.apply(Index::new(8), &again.encode().unwrap());
        assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
        assert!(replica.nursery.sowing(third), "its seed waits too");
        left.relinquish().unwrap();
        assert!(!replica.nursery.sowing(shard) && !replica.nursery.sowing(third));
        right.seed().unwrap();
        assert_eq!(keys(&right).kv().len(), Ok(1));
        let seeds = replica.layout.seeds().unwrap();
        assert!(seeds.iter().any(|(id, _)| *id == third), "{seeds:?}");
    }
}

/// A leader's image takes the place of a half in pages that no checkpoint
/// holds yet: what was to be its seed goes.
#[test]
fn a_leaders_image_takes_the_place_of_a_half_not_seeded_yet() {
    let replica = Replica::new(Keys::InPages);
    let mut left = split_unseeded(&replica);
    let shard = ShardId::new(9);
    let mut right = replica.open_shard(shard);
    let elsewhere = Replica::new(Keys::InPages);
    let _left = split_unseeded(&elsewhere);
    let mut leader = elsewhere.open_shard(shard);
    assert!(leader.apply(Index::new(8), &put(&[5])).is_ok());
    send(&mut leader, &mut right);
    assert!(!replica.layout.home(shard).is_unseeded(), "it has a state");
    left.relinquish().unwrap();
    drop(right);
    let again = replica.open_shard(shard);
    assert_eq!(again.applied(), Index::new(8), "the leader's");
}

/// A seed the disk had no room for is written once something needs it to be
/// there and there is room.
#[test]
fn a_seed_that_could_not_be_written_is_written_later() {
    for kept in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(kept);
        let mut left = split_unseeded(&replica);
        let shard = ShardId::new(9);
        let right = replica.open_shard(shard);
        let seed = replica.layout.seed_dir(shard);
        let aside = seed.with_extension("aside");
        if seed.exists() {
            std::fs::rename(&seed, &aside).unwrap();
        }
        // A file in the place of the directory: nothing goes in.
        std::fs::write(&seed, b"").unwrap();
        assert!(left.relinquish().is_err(), "it has no seed");
        assert!(replica.nursery.sowing(shard), "nor forgets that");
        std::fs::remove_file(&seed).unwrap();
        if aside.exists() {
            std::fs::rename(&aside, &seed).unwrap();
        }
        left.relinquish().unwrap();
        right.seed().unwrap();
        assert!(!replica.layout.home(shard).is_unseeded(), "it has a state");
        drop(right);
        assert_eq!(keys(&replica.open_shard(shard)).kv().len(), Ok(2));
    }
}

#[test]
fn a_shard_whose_first_state_a_crash_took_stays_closed() {
    let replica = Replica::new(Keys::InMemory);
    let _left = split_unseeded(&replica);
    let shard = ShardId::new(9);
    replica.nursery.forget(shard);
    let ground = Ground::new(
        replica.layout.home(shard),
        replica.nursery.clone(),
        replica.heralds,
    );
    let opened = ShardMachine::open(ground, shard);
    let closed = matches!(opened, Err(crate::Error::NoReplica { shard: of }) if of == shard);
    assert!(closed, "{opened:?}");
}

#[test]
fn a_log_goes_only_once_the_seeds_of_its_splits_are_written() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = split_unseeded(&replica);
    let split = Index::new(7);
    assert!(!replica.nursery.is_sown_through(SHARD, split), "not yet");
    machine.relinquish().unwrap();
    assert!(replica.nursery.is_sown_through(SHARD, split), "written");
    assert!(replica.layout.seed_snapshot(ShardId::new(9)).is_some());
}

/// An order that adds a vertex to partition `vgp`.
fn vertex(vgp: u32) -> Vec<u8> {
    let change = Change::AddNode {
        vgp: Vgp::new(vgp),
        labels: Vec::new(),
    };
    Order::Command(Proposal::new(Command::Graph(change), Deadline::from_millis(1)).unwrap())
        .encode()
        .unwrap()
}

/// What the machine holds of its graph.
fn graph(machine: &ShardMachine) -> oleaph_graph::Partitions {
    machine.read(|state| state.graph().clone())
}

#[test]
fn pages_open_with_the_graph_their_checkpoint_held() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 2);
    for (index, vgp) in (5..).zip([3, 3, 8]) {
        assert!(matches!(
            machine.apply(Index::new(index), &vertex(vgp)),
            Ok(Applied::Data(Outcome::Graphed { .. }))
        ));
    }
    let first = graph(&machine);
    let _image = machine.image(machine.applied()).unwrap();
    // Changed after the checkpoint: gone once the pages open again.
    assert!(machine.apply(Index::new(8), &vertex(9)).is_ok());
    drop(machine);
    let mut opened = replica.open();
    assert!(graph(&opened) == first, "as the checkpoint held it");
    assert_eq!(keys(&opened).kv().len(), Ok(2));

    assert!(opened.apply(Index::new(8), &vertex(3)).is_ok());
    let second = graph(&opened);
    let _again = opened.image(opened.applied()).unwrap();
    drop(opened);
    let again = replica.open();
    assert!(graph(&again) == second, "the second checkpoint");
    assert_eq!(
        second.footprints().map(|(vgp, _)| vgp).collect::<Vec<_>>(),
        [3, 8].map(Vgp::new)
    );
}

#[test]
fn a_graph_let_go_of_goes_on_as_it_was() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 2);
    for index in 5..205 {
        assert!(machine.apply(Index::new(index), &vertex(3)).is_ok());
    }
    let kept = graph(&machine);
    let dir = tempfile::tempdir().unwrap();
    let swap = Arc::new(oleaph_graph::Swap::new(dir.path()).unwrap());
    let in_memory = |of: &ShardMachine| of.read(ShardStateOn::graph_in_memory);
    let before = in_memory(&machine);
    machine.shed_graph(&swap, before).unwrap();
    assert_eq!(in_memory(&machine), before, "it has room");
    // What was looked at stays once.
    machine.shed_graph(&swap, 0).unwrap();
    machine.shed_graph(&swap, 0).unwrap();
    let after = in_memory(&machine);
    assert!(after < before, "{after} of {before}");
    assert!(graph(&machine) == kept, "it reads the same");
    machine.shed_graph(&swap, 0).unwrap();
    assert!(machine.apply(Index::new(205), &vertex(3)).is_ok());
    let last = graph(&machine);
    let _image = machine.image(machine.applied()).unwrap();
    drop(machine);
    assert!(graph(&replica.open()) == last, "all of it was kept");
}

#[test]
fn a_machine_passes_on_only_what_the_last_command_published_if_its_own() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = replica.open();
    let publish = |on: &mut ShardMachine, index: u64, said: &str| {
        assert!(on.apply(Index::new(index), &order(say(said))).is_ok());
    };
    assert!(machine.apply(Index::new(1), &order(install())).is_ok());
    publish(&mut machine, 2, "unheard");
    machine.proposed_here();
    let heard = Arc::new(Heard::default());
    replica.heralds.appoint(Arc::<Heard>::clone(&heard));
    replica.heralds.appoint(Arc::new(Heard::default()));
    machine.proposed_here();
    assert_eq!(heard.so_far(), [""; 0], "no herald, and it is gone");
    publish(&mut machine, 3, "another's");
    publish(&mut machine, 4, "own");
    machine.proposed_here();
    machine.proposed_here();
    assert_eq!(heard.so_far(), ["own"], "once, and not another's");
    publish(&mut machine, 5, "another's");
    let id = FastId::new(4, 1);
    assert!(
        machine
            .apply_fast(Index::new(6), &fast_of(id, &put(b"a")))
            .is_ok()
    );
    machine.proposed_here();
    assert_eq!(heard.so_far(), ["own"], "nor what came before a fast write");
    // What is logged goes with it.
    assert_eq!(logged("own"), [SHARD.get()], "once");
    assert_eq!(logged("another's"), [0; 0]);
}

/// A machine's image taken by its replica, for its disk alone.
fn taken(machine: &mut ShardMachine) {
    let at = machine.applied();
    let _image = machine.image(at).unwrap();
}

fn lined_up(machine: &mut ShardMachine, changes: u64) {
    let lineup = Lineup::new(Revision::new(changes), std::collections::BTreeMap::new());
    let index = Index::new(machine.applied().get().checked_add(1).unwrap());
    let installed = order(Command::Install(Install::Versions(lineup)));
    assert!(machine.apply(index, &installed).is_ok());
}

/// The revision that the state on the disk of `machine` says.
fn on_disk(machine: &ShardMachine) -> u64 {
    let footing = machine.imprint().among(BTreeSet::new(), 0);
    footing.revision().get()
}

fn a_machine_tells_what_its_disk_says(keys: Keys) {
    let replica = Replica::new(keys);
    let mut machine = filled(&replica, 2);
    lined_up(&mut machine, 3);
    assert_eq!(on_disk(&machine), 0, "no image was taken yet");
    taken(&mut machine);
    assert_eq!(on_disk(&machine), 3);
    lined_up(&mut machine, 7);
    assert_eq!(on_disk(&machine), 3, "a crash would take it back there");
    drop(machine);
    let mut again = replica.open();
    assert_eq!(on_disk(&again), 3, "as it did");
    assert_eq!(again.read(|state| state.kv().revision()).get(), 3);
    lined_up(&mut again, 9);
    let follower = Replica::new(keys);
    let mut other = follower.open();
    send(&mut again, &mut other);
    assert_eq!(on_disk(&other), 9, "an image from another");
    drop(other);
    assert_eq!(on_disk(&follower.open()), 9);
}

#[test]
fn a_machine_in_memory_tells_what_its_disk_says() {
    a_machine_tells_what_its_disk_says(Keys::InMemory);
}

#[test]
fn a_machine_in_pages_tells_what_its_disk_says() {
    a_machine_tells_what_its_disk_says(Keys::InPages);
}

/// A node that keeps answers up to date.
const NODE: Holder = Holder::new(7);

/// The words that `machine` has for [`NODE`] of `reign`; `None` when it reigns
/// no more.
fn told(machine: &ShardMachine, reign: Reign) -> Option<Vec<u64>> {
    let words = machine
        .watches()
        .words(NODE, (reign, WordsHeard::default()), Deadline::ZERO);
    let numbers = words.words.iter().map(|word| word.number.get());
    (words.reign == reign).then(|| numbers.collect())
}

/// Has `machine` watch the key of each of `numbers` as of now.
fn watch(machine: &ShardMachine, numbers: &[u8]) -> Reign {
    let watches = machine.watches();
    let reign = watches.hold(NODE, Deadline::ZERO);
    for number in numbers {
        let recorder = Recorder::default();
        recorder.key(&[*number]);
        let placed = machine.read(|state| {
            let at = state.kv().version();
            let watch = (Number::new((*number).into()), recorder.recorded().reads);
            watches.place((NODE, reign), watch, &Seen::new(at, at, |_| false))
        });
        assert_eq!(placed, Placed::Watching);
    }
    reign
}

#[test]
fn a_machine_tells_once_of_what_is_written_that_it_watches() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 3);
    let reign = watch(&machine, &[1, 2, 9]);
    for (index, key) in [(6, 0), (7, 9), (8, 1), (9, 1)] {
        assert!(machine.apply(Index::new(index), &put(&[key])).is_ok());
    }
    assert_eq!(told(&machine, reign), Some(vec![9, 1]));
}

#[test]
fn a_machine_tells_of_a_vertex_that_changes() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let vgp = Vgp::new(3);
    let add = || {
        order(Command::Graph(Change::AddNode {
            vgp,
            labels: vec![],
        }))
    };
    assert!(machine.apply(Index::new(3), &add()).is_ok());
    let watches = machine.watches();
    let reign = watches.hold(NODE, Deadline::ZERO);
    for (number, at) in [(1, 3), (2, 4)] {
        let recorder = Recorder::default();
        recorder.spots(Spot::counted_by(&Roster::new(
            None,
            Vgp::new(at)..=Vgp::new(at),
            9,
        )));
        machine.read(|state| {
            let read = state.kv().version();
            let watch = (Number::new(number), recorder.recorded().reads);
            let placed = watches.place((NODE, reign), watch, &Seen::new(read, read, |_| false));
            assert_eq!(placed, Placed::Watching);
        });
    }
    assert!(machine.apply(Index::new(4), &add()).is_ok());
    assert_eq!(told(&machine, reign), Some(vec![1]));
}

#[test]
fn a_machine_tells_of_the_value_of_a_vertex_that_was_sifted_out() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 0);
    let (label, size) = (NodeLabel::new(1), AnyProperty::new(5));
    let value = |value: u32| PropertyValue::of(&value).unwrap();
    let add = order(Command::Graph(Change::AddNode {
        vgp: Vgp::new(3),
        labels: vec![label],
    }));
    let vertex = GlobalVertexId::new(Vgp::new(3), lara_graph::NodeId::new(0));
    let set = |property, to| {
        order(Command::Graph(Change::SetProperty {
            vertex,
            property,
            value: value(to),
        }))
    };
    for (index, command) in [(3, add), (4, set(size, 3))] {
        assert!(machine.apply(Index::new(index), &command).is_ok());
    }
    let watches = machine.watches();
    let reign = watches.hold(NODE, Deadline::ZERO);
    let recorder = Recorder::default();
    machine.read(|state| {
        let bounds = [Bounds::new(size, value(4), value(5))];
        let witnessed = Reading::from(state).witnessed(Some(&recorder));
        assert!(
            witnessed
                .sifted_as_of(Deadline::ZERO, (label, &bounds))
                .is_ok()
        );
        let read = state.kv().version();
        let watch = (Number::new(1), recorder.recorded().reads);
        let placed = watches.place((NODE, reign), watch, &Seen::new(read, read, |_| false));
        assert_eq!(placed, Placed::Watching);
    });
    let other = set(AnyProperty::new(6), 4);
    assert!(machine.apply(Index::new(5), &other).is_ok());
    assert_eq!(told(&machine, reign), Some(vec![]));
    assert!(machine.apply(Index::new(6), &set(size, 4)).is_ok());
    assert_eq!(told(&machine, reign), Some(vec![1]));
}

#[test]
fn a_machine_watches_nothing_any_more_once_its_apps_or_its_state_change() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 3);
    let installed = watch(&machine, &[1]);
    assert_eq!(told(&machine, installed), Some(vec![]));
    assert!(machine.apply(Index::new(6), &order(install())).is_ok());
    assert_eq!(told(&machine, installed), None, "an app was installed");
    let halved = watch(&machine, &[1]);
    let split = split(5).encode().unwrap();
    assert!(machine.apply(Index::new(7), &split).is_ok());
    assert_eq!(
        told(&machine, halved),
        None,
        "half of it is another shard's"
    );
    let another = Replica::new(Keys::InMemory);
    let mut other = filled(&another, 4);
    let taken = watch(&other, &[1]);
    send(&mut machine, &mut other);
    assert_eq!(told(&other, taken), None, "it took another's state");
}
