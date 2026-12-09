//! A shard's machine applying orders, and its images going from one
//! replica to another, in memory and in pages.

use oleaph_cft::{Image as _, Index, Machine as _, Stage as _};
use oleaph_shard::{Applied, Epoch, NamespaceId, Shard, ShardId, ShardState, Split};
use oleaph_storage::{Command, Deadline, WriteBatch};

use super::{Held, ShardMachine};
use crate::layout::{Layout, Seed};
use crate::proposal::Proposal;
use crate::replica::cft::order::Order;
use crate::snapshot::{SnapshotBytes, SnapshotDir};
use crate::types::NodeId;
use crate::types::testing::peer;

const SHARD: ShardId = ShardId::new(4);

/// A replica's place, in memory or in pages.
#[derive(Clone, Copy)]
enum Keys {
    InMemory,
    InPages,
}

struct Replica {
    _root: tempfile::TempDir,
    layout: Layout,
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
            _root: root,
            layout,
        }
    }

    fn open(&self) -> ShardMachine {
        ShardMachine::open(self.layout.home(SHARD), SHARD).unwrap()
    }
}

fn put(key: &[u8]) -> Vec<u8> {
    let command = Command::Kv(WriteBatch::new().put(key, key));
    Order::Proposal(Proposal::new(command, Deadline::new(1)).unwrap())
        .encode()
        .unwrap()
}

fn meet(id: u64) -> Vec<u8> {
    Order::Meet(NodeId::new(id), peer(id)).encode().unwrap()
}

/// What the machine holds: its keys, as a state in memory.
fn keys(machine: &ShardMachine) -> ShardState {
    machine.read(|state| ShardState::new(state.shard().clone(), state.kv().to_memory().unwrap()))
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
fn an_order_that_does_not_decode_fails_but_counts_as_applied() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = replica.open();
    assert!(machine.apply(Index::new(1), &[9]).is_err());
    assert_eq!(machine.applied(), Index::new(1), "applied all the same");
}

#[test]
fn a_new_namespace_begins_its_shard_empty() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 2);
    let shard = Shard::whole(NamespaceId::new(7), SHARD);
    let begin = Order::Begin(shard.clone()).encode().unwrap();
    assert!(machine.apply(Index::new(5), &begin).is_ok());
    assert_eq!(
        keys(&machine),
        ShardState::new(shard, oleaph_storage::KvState::default())
    );
}

#[test]
fn a_split_sows_the_right_half_with_the_peers() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    let split = Proposal::split(Split::new([2_u8], ShardId::new(9), Epoch::ZERO)).unwrap();
    let applied = machine.apply(Index::new(7), &Order::Proposal(split).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    let seeds = replica.layout.seeds().unwrap();
    let [(id, Seed::Encoded(seed))] = seeds.as_slice() else {
        panic!("one encoded seed: {seeds:?}")
    };
    assert_eq!(*id, ShardId::new(9));
    let (held, right) = seed.decode::<Held>().unwrap();
    assert_eq!(held.applied, Index::new(7), "as of the split");
    assert_eq!(held.peers, machine.peers(), "with the shard's peers");
    assert_eq!(right.kv().len(), Ok(2), "the keys from 2 on");
    assert_eq!(keys(&machine).kv().len(), Ok(2), "and this shard the rest");
}

/// Sends `from`'s image at its applied index to `to`, chunk by chunk.
fn send(from: &mut ShardMachine, to: &mut ShardMachine) {
    let at = from.applied();
    let image = from.image(at).unwrap();
    let mut stage = to.stage().unwrap();
    for index in 0..image.count() {
        stage.put(&image.chunk(index).unwrap().unwrap()).unwrap();
    }
    assert_eq!(image.chunk(image.count()).unwrap(), None, "past the last");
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
            .load()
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

#[test]
fn an_image_is_only_of_where_the_machine_is() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 2);
    assert!(machine.image(Index::new(1)).is_err(), "an older index");
}

#[test]
fn a_stage_restores_only_the_index_its_image_holds() {
    let leader = Replica::new(Keys::InMemory);
    let follower = Replica::new(Keys::InMemory);
    let mut sent = filled(&leader, 3);
    let at = sent.applied();
    let image = sent.image(at).unwrap();
    let mut taken = follower.open();
    let mut stage = taken.stage().unwrap();
    for index in 0..image.count() {
        stage.put(&image.chunk(index).unwrap().unwrap()).unwrap();
    }
    let later = Index::new(at.get() + 1);
    assert!(taken.restore(stage, later).is_err(), "another index");
    let empty = taken.stage().unwrap();
    assert!(taken.restore(empty, at).is_err(), "no chunk came");
}

#[test]
fn a_stage_refuses_a_first_chunk_that_is_no_meta() {
    let follower = Replica::new(Keys::InMemory);
    let mut taken = follower.open();
    let mut stage = taken.stage().unwrap();
    assert!(stage.put(&[1, 2, 3]).is_err());
}

#[test]
fn held_reads_back_as_written() {
    let held = Held {
        applied: Index::new(9),
        peers: [(NodeId::new(1), peer(1)), (NodeId::new(3), peer(3))].into(),
    };
    let mut out = Vec::new();
    crate::codec::Meta::put(&held, &mut out);
    let bytes = SnapshotBytes::of_chunks(&held, &[]).unwrap();
    assert_eq!(bytes.chunks::<Held>().unwrap().0, held);
    let mut reader = oleaph_codec::Reader::new(&out);
    assert_eq!(
        <Held as crate::codec::Meta>::read(&mut reader).unwrap(),
        held
    );
}

#[test]
fn a_replica_that_holds_nothing_opens_as_its_whole_shard_empty() {
    let replica = Replica::new(Keys::InMemory);
    let machine = replica.open();
    assert_eq!(machine.applied(), Index::ZERO);
    assert_eq!(
        keys(&machine),
        ShardState::new(
            Shard::whole(NamespaceId::DEFAULT, SHARD),
            oleaph_storage::KvState::default()
        )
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
    let state = crate::state_machine::empty(SHARD);
    snapshots
        .store(&SnapshotBytes::encode(&held, &state).unwrap())
        .unwrap();
    let opened = replica.open();
    assert_eq!(opened.applied(), checkpoint, "at the checkpoint");
    assert_eq!(keys(&opened).kv().len(), Ok(5));
}
