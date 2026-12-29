use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::{Keeper, Layouts, Room};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, TxnId};
use parking_lot::Mutex;

use super::{Audited, PERSISTENCE, Stake};
use crate::Direct;
use crate::remote::{Call, Chunk, ChunkName, Part, Reply, Request, Share, Sharing};
use crate::shards::untold::{Task, Untold};
use crate::shards::{Error, Shards};

use Mood::{Confused, Down, Fine, Full, Hangs, Left};

const HERE: SpaceId = SpaceId::DEFAULT;

/// How a node answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mood {
    Fine,
    /// It takes nothing more.
    Full,
    /// It is not known to hold a replica any more, or not yet.
    Left,
    Down,
    /// It never answers, and never fails.
    Hangs,
    /// It takes what it is asked about for another chunk that it has.
    Confused,
}

/// A node, and what it has.
#[derive(Debug, Clone)]
struct Node {
    mood: Mood,
    has: Vec<Share>,
}

impl Node {
    fn answer(&mut self, sharing: Sharing) -> Option<Reply> {
        let is = |share: &&Share, name, part| share.chunk() == name && share.part() == part;
        Some(match (self.mood, sharing) {
            (Down | Hangs, _) => return None,
            (Left, _) => Reply::NoReplica,
            (Full, Sharing::Hold(_)) => Reply::Failed("full".to_owned()),
            (_, Sharing::Hold(share)) => {
                let name = share.chunk();
                self.has.retain(|had| *had != share);
                self.has.push(share);
                Reply::Held(name)
            }
            (Confused, Sharing::Affirm(..)) => Reply::Held(self.has.first()?.chunk()),
            (Confused, Sharing::Prove(_, _, leaf)) => Reply::Proof(self.has.first()?.prove(leaf)?),
            (Confused, Sharing::Give(..)) => {
                Reply::Shares(self.has.first().cloned().into_iter().collect())
            }
            (_, Sharing::Affirm(name, part)) => {
                if self.has.iter().any(|share| is(&share, name, part)) {
                    Reply::Held(name)
                } else {
                    Reply::Shares(Vec::new())
                }
            }
            (_, Sharing::Give(name, part)) => {
                let cut = |share: &Share| match share {
                    Share::Whole(chunk) if chunk.name() == name => Share::of(chunk, [part]).pop(),
                    Share::Whole(_) | Share::Piece(_) => {
                        is(&share, name, part).then(|| share.clone())
                    }
                };
                Reply::Shares(self.has.iter().find_map(cut).into_iter().collect())
            }
            (Full, Sharing::Prove(..)) => Reply::Failed("its disk".to_owned()),
            (_, Sharing::Prove(name, part, leaf)) => {
                let its = self.has.iter().find(|share| is(share, name, part));
                its.and_then(|share| share.prove(leaf))
                    .map_or_else(|| Reply::Shares(Vec::new()), Reply::Proof)
            }
            (_, Sharing::Any(name)) => {
                let of = self.has.iter().filter(|share| share.chunk() == name);
                Reply::Shares(of.cloned().collect())
            }
        })
    }
}

/// Nodes, of which the first few are the replicas of the one shard.
#[derive(Debug)]
struct World {
    nodes: Mutex<BTreeMap<NodeId, Node>>,
    replicas: u64,
    layouts: Arc<Layouts>,
    assurance: Assurance,
    /// What was asked for as whom, by node.
    asked: Mutex<Vec<(u64, Sharing)>>,
    /// What runs apart from the caller, where anything does.
    apart: Option<Untold>,
    /// The nodes that answer again one pause after another, the last first.
    recovering: Mutex<Vec<u64>>,
    /// What the time is, by the pauses so far and the waits for nodes that are
    /// down.
    clock: Mutex<Duration>,
}

/// The layouts after `keepers` keepers, the nodes from 1, came.
fn seated(before: &Layouts, keepers: u64) -> Layouts {
    let room = Room::new(10).unwrap();
    let keepers: Vec<Keeper> = (1..=keepers)
        .map(|id| Keeper::new(NodeId::new(id), room, None))
        .collect();
    before.next(&keepers, &BTreeSet::new()).unwrap()
}

impl World {
    /// Nodes in these moods, with nothing, the first `replicas` of which
    /// hold the shard.
    fn new(moods: &[Mood], replicas: u64, layouts: Layouts) -> Self {
        let node = |mood: &Mood| Node {
            mood: *mood,
            has: Vec::new(),
        };
        Self {
            nodes: Mutex::new((1..).map(NodeId::new).zip(moods.iter().map(node)).collect()),
            replicas,
            layouts: Arc::new(layouts),
            assurance: Assurance::Cft,
            asked: Mutex::default(),
            apart: None,
            recovering: Mutex::default(),
            clock: Mutex::default(),
        }
    }

    /// A committee of `members`, the nodes from 1, and one node more. Each
    /// member has its piece of `chunk`.
    fn committee(members: u64, chunk: &Chunk) -> Self {
        let moods = (0..=members).map(|_| Fine).collect::<Vec<_>>();
        let mut world = Self::new(&moods, members, Layouts::default());
        world.assurance = Assurance::Bft;
        let seats = Direct::new(&world).seats(HERE, Some(b"k"), chunk.name());
        for id in 1..=members {
            let part = seats.as_ref().unwrap().part_of(NodeId::new(id)).unwrap();
            world.give(id, piece(chunk, &part.to_string()));
        }
        world
    }

    /// Without keepers: every node is a replica.
    fn whole(moods: &[Mood]) -> Self {
        let replicas = u64::try_from(moods.len()).unwrap();
        Self::new(moods, replicas, Layouts::default())
    }

    /// Has `length` go by.
    fn pass(&self, length: Duration) {
        let mut clock = self.clock.lock();
        *clock = clock.saturating_add(length);
    }

    fn set(&self, node: u64, change: impl FnOnce(&mut Node)) {
        change(self.nodes.lock().get_mut(&NodeId::new(node)).unwrap());
    }

    /// Has `node` have `share`.
    fn give(&self, node: u64, share: Share) {
        self.set(node, |node| node.has.push(share));
    }

    /// What each node that has any of the chunk has of it.
    fn having(&self, name: ChunkName) -> Vec<(u64, String)> {
        let nodes = self.nodes.lock().clone();
        nodes
            .into_iter()
            .flat_map(|(id, node)| node.has.into_iter().map(move |share| (id.get(), share)))
            .filter(|(_, share)| share.chunk() == name)
            .map(|(id, share)| (id, share.part().to_string()))
            .collect()
    }

    fn answer(&self, node: NodeId, sharing: Sharing) -> Option<Reply> {
        self.asked.lock().push((node.get(), sharing.clone()));
        self.nodes.lock().get_mut(&node)?.answer(sharing)
    }

    fn hold(&self, chunk: &Chunk) -> Result<ChunkName, Error> {
        let held = Direct::new(self).hold(HERE, b"k", chunk);
        held.now_or_never().unwrap()
    }

    fn chunk(&self, name: ChunkName) -> Result<Option<Chunk>, Error> {
        let got = Direct::new(self).chunk(HERE, Some(b"k"), name);
        got.now_or_never().unwrap()
    }

    /// Has those that are to keep the chunk named `name` say that they do,
    /// out of `whole` for those that lack it.
    fn affirm(&self, name: ChunkName, whole: Option<&Chunk>) -> Result<(), Error> {
        let whole = std::future::ready(whole.cloned());
        let affirmed = Direct::new(self).affirm(HERE, (b"k", name), whole);
        affirmed.now_or_never().unwrap()
    }

    fn share(&self, name: ChunkName, part: Part) -> Result<Option<Share>, Error> {
        self.share_with(name, part, &[])
    }

    /// `part` for a node that has `own` of the chunk.
    fn share_with(
        &self,
        name: ChunkName,
        part: Part,
        own: &[Share],
    ) -> Result<Option<Share>, Error> {
        let got = Direct::new(self).share(HERE, (b"k", name), part, own.to_vec());
        got.now_or_never().unwrap()
    }

    /// The node at each seat of the chunk named `name`, in the order of the
    /// pieces.
    fn seats(&self, name: ChunkName) -> Vec<u64> {
        let layout = self.layouts.now().unwrap();
        let group = oleaph_meta::keepers::layout::Group::of(name.as_bytes());
        layout.seats(group).iter().map(|node| node.get()).collect()
    }
}

impl Shards for World {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(self.assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        None
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(1)
    }

    /// A short one is over at once, and the longest once as much time went by.
    async fn pause(&self, length: Duration) {
        if length < PERSISTENCE {
            self.pass(length);
            let recovered = self.recovering.lock().pop();
            if let Some(node) = recovered {
                self.set(node, |node| node.mood = Fine);
            }
            return;
        }
        let over = self.clock.lock().saturating_add(length);
        std::future::poll_fn(|_| {
            if *self.clock.lock() < over {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some((1..=self.replicas).map(NodeId::new).collect())
    }

    fn layouts(&self) -> Arc<Layouts> {
        Arc::clone(&self.layouts)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        self.nodes.lock().keys().copied().collect()
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let (Request::Shard(_, Call::Share(sharing)) | Request::Share(_, sharing)) = request else {
            return None;
        };
        let mood = self.nodes.lock().get(&node)?.mood;
        if mood == Hangs {
            self.asked.lock().push((node.get(), sharing));
            return std::future::pending().await;
        }
        if mood == Down {
            self.pass(Duration::from_secs(1));
        }
        self.answer(node, sharing)
    }

    fn untold(&self) -> Option<&Untold> {
        self.apart.as_ref()
    }
}

fn chunk(byte: u8) -> Chunk {
    Chunk::new(vec![byte; 1000]).unwrap()
}

/// A chunk whose name starts with `first`.
fn chunk_of(first: u8) -> Chunk {
    let numbers = 0_u32..;
    let mut chunks = numbers.filter_map(|number| Chunk::new(number.to_le_bytes().to_vec()));
    chunks
        .find(|chunk| chunk.name().as_bytes()[0] == first)
        .unwrap()
}

/// The part of `chunk` written `part`.
fn piece(chunk: &Chunk, part: &str) -> Share {
    Share::of(chunk, [part.parse().unwrap()]).pop().unwrap()
}

/// `share`, if it is a piece, as one that a liar passes off as a piece of
/// the chunk named `name`.
fn forged(share: &Share, name: ChunkName) -> Share {
    let mut bytes = Vec::new();
    share.encode(&mut bytes).unwrap();
    // Past its tag, the code and the index.
    bytes[4..36].copy_from_slice(name.as_bytes());
    Share::decode(&mut Reader::new(&bytes)).unwrap()
}

fn whole(chunk: &Chunk) -> Share {
    Share::Whole(chunk.clone())
}

#[test]
fn a_read_hands_the_chunk_to_the_replicas_that_lack_it() {
    // The one that has it is asked last, or the others are not told of.
    for first in 0..4 {
        let wanted = chunk_of(first);
        let name = wanted.name();
        let world = World::whole(&[Fine; 4]);
        let last = u64::from((first + 3) % 4 + 1);
        world.give(last, whole(&wanted));
        world.give(last % 4 + 1, whole(&chunk(9)));
        world.set((last + 1) % 4 + 1, |node| node.mood = Down);
        assert_eq!(world.chunk(name), Ok(Some(wanted)));
        assert_eq!(world.having(name).len(), 3, "all but the one down");
    }
}

#[test]
fn a_client_that_knows_no_node_cannot_tell_that_none_has_a_chunk() {
    let world = World::new(&[], 0, Layouts::default());
    let got = Direct::new(&world).chunk(HERE, None, chunk(1).name());
    assert_eq!(got.now_or_never().unwrap(), Err(Error::Unanswered));
}

#[test]
fn a_chunk_no_replica_has_is_asked_of_the_other_nodes() {
    let wanted = chunk(1);
    let name = wanted.name();
    let mut world = World::whole(&[Fine, Left, Fine, Left]);
    world.replicas = 2;
    world.give(3, whole(&wanted));
    assert_eq!(world.chunk(name), Ok(Some(wanted)));
    let having = [1, 3].map(|id| (id, "whole".to_owned()));
    assert_eq!(
        world.having(name),
        having,
        "handed to the one that lacked it"
    );

    let nowhere = World::whole(&[Fine, Left]);
    assert_eq!(nowhere.chunk(name), Ok(None), "nowhere");
    let perhaps = World::whole(&[Fine, Down]);
    assert_eq!(perhaps.chunk(name), Err(Error::Unanswered), "perhaps");
    let silent = World::whole(&[Left, Left]);
    assert_eq!(
        silent.chunk(name),
        Err(Error::Unanswered),
        "no replica said"
    );
}

#[test]
fn a_chunk_is_affirmed_once_every_one_that_is_to_keep_it_does() {
    let wanted = chunk(1);
    let name = wanted.name();
    let world = World::whole(&[Fine; 3]);
    world.give(1, whole(&wanted));
    world.give(3, whole(&wanted));
    let unheld = Err(Error::Unheld { held: 2, needed: 3 });
    assert_eq!(world.affirm(name, None), unheld);
    assert_eq!(world.affirm(name, Some(&wanted)), Ok(()));
    assert_eq!(world.having(name).len(), 3);
    assert_eq!(world.affirm(name, None), Ok(()), "none lacks it any more");
    for mood in [Down, Left] {
        world.set(2, |node| node.mood = mood);
        let affirmed = world.affirm(name, Some(&wanted));
        assert_eq!(affirmed, Err(Error::Unanswered));
    }
}

#[test]
fn a_chunk_is_affirmed_only_once_each_that_lacks_it_took_it() {
    let wanted = chunk(1);
    let world = World::whole(&[Fine, Full]);
    let unheld = Error::Unheld { held: 1, needed: 2 };
    let affirmed = world.affirm(wanted.name(), Some(&wanted));
    assert_eq!(affirmed, Err(unheld));
}

#[test]
fn replicas_take_turns_to_be_asked_first() {
    for (first, order) in [(0, [1, 2, 3]), (4, [2, 3, 1])] {
        let name = chunk_of(first).name();
        let world = World::whole(&[Fine; 3]);
        assert_eq!(world.chunk(name), Ok(None));
        let asked = world.asked.lock().clone();
        let give = |(id, sharing): &(u64, Sharing)| {
            (*sharing == Sharing::Give(name, Part::Whole)).then_some(*id)
        };
        assert_eq!(asked.iter().filter_map(give).collect::<Vec<_>>(), order);
    }
}

#[test]
fn a_chunk_is_held_in_pieces_where_there_are_keepers_enough() {
    let wanted = chunk(1);
    let name = wanted.name();
    let world = World::new(&[Fine; 6], 3, seated(&Layouts::default(), 6));
    let seats = world.seats(name);
    let given = Direct::new(&world).seats(HERE, Some(b"k"), name);
    assert_eq!(given.unwrap().first(), Some(NodeId::new(seats[0])));
    // One may fail right after: as many as of three replicas.
    world.set(seats[5], |node| node.mood = Down);
    assert_eq!(world.hold(&wanted), Ok(name));
    let mut expected: Vec<(u64, String)> = seats
        .iter()
        .zip(0..5)
        .map(|(id, at)| (*id, format!("4+2.{at}")))
        .collect();
    expected.sort();
    assert_eq!(world.having(name), expected);
    // Any four make it, and one that lacks its own is handed it.
    world.set(seats[1], |node| node.has.clear());
    world.set(seats[5], |node| node.mood = Fine);
    assert_eq!(world.chunk(name), Ok(Some(wanted.clone())));
    assert_eq!(world.having(name).len(), 5, "the last was not asked");
    assert_eq!(world.affirm(name, Some(&wanted)), Ok(()));
    assert_eq!(world.having(name).len(), 6);
    // Four nodes were read from, where all have theirs.
    world.asked.lock().clear();
    assert_eq!(world.chunk(name), Ok(Some(wanted)));
    let asked: Vec<u64> = world.asked.lock().iter().map(|(id, _)| *id).collect();
    assert_eq!(asked, seats[..4]);
}

#[test]
fn too_few_keepers_leave_the_chunk_whole_with_the_replicas() {
    let wanted = chunk(1);
    let name = wanted.name();
    for mood in [Down, Full, Hangs] {
        let world = World::new(&[Fine; 9], 3, seated(&Layouts::default(), 6));
        for seat in world.seats(name).into_iter().filter(|id| *id > 3) {
            world.set(seat, |node| node.mood = mood);
        }
        assert_eq!(world.hold(&wanted), Ok(name), "{mood:?}");
        let having = world.having(name);
        let copies = having.iter().filter(|(_, part)| part == "whole");
        assert!(copies.count() >= 2, "a majority of them: {having:?}");
        for seat in world.seats(name) {
            // Whoever does not answer is given up in time.
            world.set(seat, |node| match node.mood {
                Hangs => node.mood = Down,
                Fine | Full | Left | Down | Confused => {}
            });
        }
        assert_eq!(world.chunk(name), Ok(Some(wanted.clone())), "{mood:?}");
    }
    let world = World::new(&[Down; 6], 3, seated(&Layouts::default(), 6));
    let unheld = Error::Unheld { held: 0, needed: 2 };
    assert_eq!(world.hold(&wanted), Err(unheld));
}

#[test]
fn as_many_keepers_may_fail_as_replicas_could() {
    let wanted = chunk(1);
    for (replicas, down, held) in [(1, 2, true), (3, 1, true), (3, 2, false), (5, 1, false)] {
        let world = World::new(&[Fine; 9], replicas, seated(&Layouts::default(), 6));
        for seat in world.seats(wanted.name()).into_iter().take(down) {
            world.set(seat, |node| node.mood = Full);
        }
        assert_eq!(world.hold(&wanted), Ok(wanted.name()));
        let having = world.having(wanted.name());
        let in_pieces = having.iter().all(|(_, part)| part != "whole");
        assert_eq!(in_pieces, held, "{replicas} replicas, {down} full");
    }
}

/// Six keepers of pieces, of which those at the first and the last seat are
/// lost, and those at two others are down.
fn short_of_two(wanted: &Chunk) -> (World, [u64; 2]) {
    let world = World::new(&[Fine; 6], 3, seated(&Layouts::default(), 6));
    assert_eq!(world.hold(wanted), Ok(wanted.name()));
    let seats = world.seats(wanted.name());
    let away = [seats[1], seats[4]];
    for seat in [seats[0], seats[5]].into_iter().chain(away) {
        world.set(seat, |node| node.mood = Down);
    }
    world.asked.lock().clear();
    (world, away)
}

/// How often the nodes were all asked for whatever they have.
fn sought(world: &World) -> usize {
    let asked = world.asked.lock().clone();
    asked
        .iter()
        .filter(|(id, sharing)| *id == 1 && matches!(sharing, Sharing::Any(_)))
        .count()
}

#[test]
fn a_read_waits_for_nodes_that_are_out_of_reach_for_a_moment() {
    let wanted = chunk(1);
    let (world, away) = short_of_two(&wanted);
    // Four make it, and two are lost: it takes both of these.
    world.recovering.lock().extend(away);
    assert_eq!(world.chunk(wanted.name()), Ok(Some(wanted)));
    assert!(sought(&world) > 1, "asked again");
}

#[test]
fn a_read_gives_up_on_nodes_that_stay_away() {
    let wanted = chunk(1);
    let (world, _away) = short_of_two(&wanted);
    assert_eq!(world.chunk(wanted.name()), Err(Error::Unanswered));
    // Four are down, and each takes a second to miss.
    assert_eq!(sought(&world), 4, "once, and then for nine seconds");
    let part = "4+2.0".parse().unwrap();
    world.asked.lock().clear();
    let share = world.share(wanted.name(), part);
    assert_eq!(share, Err(Error::Unanswered));
    assert_eq!(sought(&world), 1, "mending looks again by itself");
}

#[test]
fn keepers_are_not_trusted_with_a_byzantine_fault_tolerant_space() {
    let wanted = chunk(1);
    let mut world = World::new(&[Fine; 6], 4, seated(&Layouts::default(), 6));
    world.assurance = Assurance::Bft;
    assert_eq!(world.hold(&wanted), Ok(wanted.name()));
    let whole: Vec<_> = (1..=3).map(|id| (id, "whole".to_owned())).collect();
    assert_eq!(world.having(wanted.name())[..3], whole);
}

#[test]
fn a_committee_keeps_as_many_pieces_as_outlast_its_liars_and_a_loss() {
    for (members, first, last) in [
        (1, "whole", "whole"),
        (3, "whole", "whole"),
        (4, "2+2.0", "2+2.3"),
        (6, "4+2.0", "4+2.5"),
        (13, "8+5.0", "8+5.12"),
        (255, "170+85.0", "170+85.254"),
        (256, "whole", "whole"),
    ] {
        let mut world = World::new(&[], members, Layouts::default());
        world.assurance = Assurance::Bft;
        let seats = Direct::new(&world).seats(HERE, Some(b"k"), chunk(1).name());
        let part = |id| seats.as_ref()?.part_of(NodeId::new(id));
        assert_eq!(part(1).unwrap().to_string(), first, "{members}");
        assert_eq!(part(members).unwrap().to_string(), last, "{members}");
        assert_eq!(part(members + 1), None);
    }
}

#[test]
fn a_member_that_lacks_its_piece_is_left_to_make_it() {
    let wanted = chunk(1);
    let name = wanted.name();
    let world = World::committee(4, &wanted);
    world.set(2, |node| node.has.clear());
    world.set(3, |node| node.has.clear());
    let unheld = Err(Error::Unheld { held: 2, needed: 4 });
    assert_eq!(world.affirm(name, Some(&wanted)), unheld);
    let having = [(1, "2+2.0"), (4, "2+2.3")];
    let having = having.map(|(id, part)| (id, part.to_owned()));
    assert_eq!(world.having(name), having);
    for id in 2..=3 {
        world.give(id, piece(&wanted, &format!("2+2.{}", id - 1)));
    }
    assert_eq!(world.affirm(name, None), Ok(()));
}

#[test]
fn a_member_of_a_committee_too_small_for_pieces_is_handed_the_whole() {
    let wanted = chunk(1);
    let name = wanted.name();
    let world = World::committee(3, &wanted);
    world.set(2, |node| node.has.clear());
    assert_eq!(world.affirm(name, Some(&wanted)), Ok(()));
    let having = [1, 2, 3].map(|id| (id, "whole".to_owned()));
    assert_eq!(world.having(name), having);
}

#[test]
fn a_chunk_is_read_from_a_committee_whatever_its_liars_give() {
    let (wanted, other) = (chunk(1), chunk(2));
    let name = wanted.name();
    let world = World::committee(7, &wanted);
    assert_eq!(world.chunk(name), Ok(Some(wanted.clone())));
    assert_eq!(world.asked.lock().len(), 4, "as many as make it");
    for liar in [1, 3] {
        let lie = forged(&piece(&other, &format!("4+3.{}", liar - 1)), name);
        world.set(liar, |node| node.has = vec![lie]);
    }
    world.asked.lock().clear();
    assert_eq!(world.chunk(name), Ok(Some(wanted.clone())));
    let asked: Vec<u64> = world.asked.lock().iter().map(|(id, _)| *id).collect();
    assert_eq!(asked, [1, 2, 3, 4, 5, 6], "one more for each that lied");
    // Who knows no object that it is of finds it still.
    let found = Direct::new(&world).chunk(HERE, None, name);
    assert_eq!(found.now_or_never().unwrap(), Ok(Some(wanted)));
    let nowhere = Direct::new(&world).chunk(HERE, None, chunk(3).name());
    assert_eq!(nowhere.now_or_never().unwrap(), Ok(None));
}

#[test]
fn a_member_whose_seat_moved_takes_its_piece_from_its_neighbour() {
    let (wanted, other) = (chunk(1), chunk(2));
    let name = wanted.name();
    let world = World::committee(7, &wanted);
    // Node 4 kept piece 3 until one before it left, and is to keep piece 2,
    // which the node after the one that left has.
    let (own, part) = (piece(&wanted, "4+3.3"), "4+3.2".parse().unwrap());
    let theirs = piece(&wanted, "4+3.2");
    world.set(3, |node| node.has.clear());
    world.set(2, |node| node.has = vec![theirs.clone()]);
    let asked = || std::mem::take(&mut *world.asked.lock());
    let share = |has: &[Share]| world.share_with(name, part, has);
    assert_eq!(share(std::slice::from_ref(&own)), Ok(Some(theirs.clone())));
    let ids: Vec<u64> = asked().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [2], "one piece is all it takes");
    // It does not take what only the neighbour says is of the chunk.
    let lie = forged(&piece(&other, "4+3.2"), name);
    world.set(2, |node| node.has = vec![lie]);
    assert_eq!(share(&[own]), Ok(Some(theirs.clone())));
    drop(asked());
    assert_eq!(share(&[]), Ok(Some(theirs.clone())), "nor without any");
    let of_the_neighbour = asked().iter().filter(|(id, _)| *id == 2).count();
    assert_eq!(of_the_neighbour, 1, "its own piece, for the chunk");
    // One that has the chunk asks no one.
    assert_eq!(share(&[whole(&wanted)]), Ok(Some(theirs)));
    assert_eq!(asked(), []);
}

#[test]
fn a_chunk_is_read_from_those_that_kept_it_before() {
    let wanted = chunk(1);
    let name = wanted.name();
    let six = seated(&Layouts::default(), 6);
    let mut world = World::new(&[Fine; 9], 3, six.clone());
    assert_eq!(world.hold(&wanted), Ok(name));
    let before = world.having(name).len();
    world.layouts = Arc::new(seated(&six, 9));
    world.asked.lock().clear();
    assert_eq!(world.chunk(name), Ok(Some(wanted.clone())));
    let asked = world.asked.lock().clone();
    let any = asked
        .iter()
        .any(|(_, sharing)| matches!(sharing, Sharing::Any(_)));
    assert!(!any, "no need to ask everyone");
    let after = world.having(name);
    assert_eq!(after.len(), before + 9, "and each has its new piece");
    // Two layouts on, whoever has it still is found.
    let ten = seated(&seated(&six, 9), 14);
    let mut later = World::new(&[Fine; 14], 3, ten);
    for share in Share::of(
        &wanted,
        [0, 2, 3, 5].map(|at| format!("4+2.{at}").parse().unwrap()),
    ) {
        later.give(14, share);
    }
    assert_eq!(later.chunk(name), Ok(Some(wanted)));
    later.assurance = Assurance::Cft;
}

#[test]
fn a_seat_that_moved_gets_its_piece_from_the_one_before() {
    let wanted = chunk(1);
    let name = wanted.name();
    let six = seated(&Layouts::default(), 6);
    let room = Room::new(10).unwrap();
    let mut world = World::new(&[Fine; 7], 3, six.clone());
    assert_eq!(world.hold(&wanted), Ok(name));
    let seats = world.seats(name);
    // The keeper at the third seat goes, and node 7 comes.
    let others = (1..=7).filter(|id| *id != seats[2]);
    let keepers: Vec<Keeper> = others
        .map(|id| Keeper::new(NodeId::new(id), room, None))
        .collect();
    world.layouts = Arc::new(six.next(&keepers, &BTreeSet::new()).unwrap());
    let part: Part = "4+2.2".parse().unwrap();
    let theirs = Share::of(&wanted, [part]).pop();
    world.asked.lock().clear();
    assert_eq!(world.share(name, part), Ok(theirs.clone()));
    assert_eq!(world.asked.lock().len(), 1, "from the one that had it");
    // It is made out of others when that one has none.
    world.set(seats[2], |node| node.has.clear());
    assert_eq!(world.share(name, part), Ok(theirs));
    assert_eq!(world.share(ChunkName::of(b"none"), part), Ok(None));
    let copy = world.share(name, Part::Whole);
    assert_eq!(copy, Ok(Some(whole(&wanted))));
}

#[test]
fn what_is_not_of_the_chunk_is_passed_over() {
    let (wanted, other) = (chunk(1), chunk(2));
    let name = wanted.name();
    let world = World::whole(&[Fine; 3]);
    // A node that answers with another chunk for this one.
    let mut gathered = crate::remote::Gathered::new(name);
    assert_eq!(gathered.add(whole(&other)), None);
    world.give(2, whole(&wanted));
    assert_eq!(world.chunk(name), Ok(Some(wanted)));
}

#[test]
fn a_node_that_answers_with_another_chunk_lacks_this_one() {
    let (wanted, other) = (chunk(1), chunk(2));
    let name = wanted.name();
    let world = World::whole(&[Confused; 2]);
    (1..=2).for_each(|id| world.give(id, whole(&other)));
    assert_eq!(world.affirm(name, Some(&wanted)), Err(Error::Unanswered));
    // Whichever is read from last has it.
    let last = if usize::from(name.as_bytes()[0]) % 2 == 0 {
        2
    } else {
        1
    };
    world.set(last, |node| {
        *node = Node {
            mood: Fine,
            has: vec![whole(&wanted)],
        }
    });
    assert_eq!(world.chunk(name), Ok(Some(wanted)));
    let having: Vec<u64> = world.having(name).into_iter().map(|(id, _)| id).collect();
    assert_eq!(having, [1, 2], "it was handed the chunk");
}

#[test]
fn the_rest_take_their_parts_behind_the_caller() {
    static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());
    let wanted = chunk(1);
    let name = wanted.name();
    let mut world = World::new(&[Fine; 6], 3, seated(&Layouts::default(), 6));
    world.apart = Some(Untold::new(|task| {
        TASKS.lock().push(task);
        Ok(())
    }));
    let world = Arc::new(world);
    let held = Direct::new(&world).hold(HERE, b"k", &wanted);
    assert_eq!(held.now_or_never(), Some(Ok(name)));
    let tasks = std::mem::take(&mut *TASKS.lock());
    for task in tasks {
        task.now_or_never().unwrap();
    }
    assert_eq!(world.having(name).len(), 6, "every one");
}

#[test]
fn a_node_shows_that_it_has_its_part() {
    let [wanted, other] = [1, 2].map(chunk);
    let name = wanted.name();
    let keepers = World::new(&[Fine; 6], 3, seated(&Layouts::default(), 6));
    assert_eq!(keepers.hold(&wanted), Ok(name));
    let at = keepers.seats(name);
    keepers.set(at[1], |node| node.has.clear());
    keepers.set(at[2], |node| node.mood = Down);
    keepers.set(at[3], |node| node.mood = Full);
    keepers.set(at[4], |node| node.mood = Left);
    let others = Share::of(&other, ["4+2.5".parse().unwrap()]);
    let last = Node {
        mood: Confused,
        has: others,
    };
    keepers.set(at[5], |node| *node = last);
    let audit = |own: Share, node| {
        let direct = Direct::new(&keepers);
        let seats = direct.seats(HERE, Some(b"k"), name).unwrap();
        assert!(seats.nodes().map(NodeId::get).eq(at.iter().copied()));
        let asked = direct.audit(&seats, std::slice::from_ref(&own), (NodeId::new(node), 7));
        asked.now_or_never().unwrap()
    };
    let expected = [
        Audited::Kept,
        Audited::Lacking,
        Audited::Silent,
        Audited::Wrong,
        Audited::Lacking,
        Audited::Wrong,
    ];
    for own in [whole(&wanted), piece(&wanted, "4+2.3")] {
        let found: Vec<_> = at.iter().map(|id| audit(own.clone(), *id)).collect();
        assert_eq!(found, expected.map(Some), "to one that has {own:?}");
    }
    assert_eq!(
        audit(piece(&wanted, "2+2.0"), at[0]),
        None,
        "no way to tell"
    );
    assert_eq!(audit(whole(&wanted), 7), None, "it is to keep none");
}

#[test]
fn a_majority_of_replicas_and_a_quorum_of_a_committee_hold_a_chunk() {
    let wanted = chunk(1);
    for (assurance, nodes, needed) in [
        (Assurance::Cft, 1, 1),
        (Assurance::Cft, 3, 2),
        (Assurance::Cft, 4, 3),
        (Assurance::Cft, 5, 3),
        (Assurance::Bft, 1, 1),
        (Assurance::Bft, 4, 3),
        (Assurance::Bft, 6, 5),
        (Assurance::Bft, 7, 5),
    ] {
        let mut world = World::whole(&vec![Down; nodes]);
        world.assurance = assurance;
        let unheld = Error::Unheld { held: 0, needed };
        assert_eq!(world.hold(&wanted), Err(unheld), "{assurance:?} {nodes}");
    }
}

#[test]
fn a_node_has_a_stake_where_it_holds_a_shard_or_is_to_keep_pieces() {
    let [notes, other] = [HERE, SpaceId::new(7)];
    // The first two nodes hold the shard, and three keep pieces.
    let mut world = World::new(&[Fine; 4], 2, seated(&Layouts::default(), 3));
    let of = |laid: &World, me, kept: &[SpaceId]| {
        let shards = vec![Shard::first()];
        Direct::new(laid).stakes(NodeId::new(me), shards, kept.to_vec())
    };
    let holders = BTreeSet::from([1, 2].map(NodeId::new));
    let held = BTreeMap::from([(ShardId::FIRST, holders)]);
    let seated_by = |layout| BTreeMap::from([(notes, Stake::new(BTreeMap::new(), layout))]);
    let holding = |layout| BTreeMap::from([(notes, Stake::new(held.clone(), layout))]);
    assert_eq!(of(&world, 1, &[]), holding(1));
    assert_eq!(of(&world, 3, &[]), seated_by(1), "a keeper, of any");
    assert_eq!(of(&world, 4, &[]), BTreeMap::new());
    assert_eq!(of(&world, 4, &[notes]), seated_by(1), "it has chunks still");
    let both: Vec<_> = of(&world, 1, &[other]).into_keys().collect();
    assert_eq!(both, [notes, other]);
    world.assurance = Assurance::Bft;
    assert_eq!(of(&world, 1, &[]), holding(0));
    assert_eq!(of(&world, 3, &[]), BTreeMap::new(), "not of the committee");
}
