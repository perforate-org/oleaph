//! How the nodes that keep a chunk find out whether the others do. A node
//! mends what it lacks by itself ([`Mending`](super::mending)), so what is
//! left to find is one that says that it keeps its part, or takes itself to,
//! and does not: its disk lost or rotted what it has not read since, or it
//! lies.
//!
//! There is no auditor: each node asks the others about some of the chunks
//! that it keeps a part of itself, picked at random, as only such a one
//! knows, without a word from the one it asks, what the others' parts hash
//! to. It has each show a leaf of its part, picked at random as well
//! ([`Direct::audit`]). The other reads its part whole for it, so that being
//! asked has it find what rotted, too.
//!
//! Once is not enough to tell that a node fails: the chunk may just have
//! been swept as its object was deleted, or have come to the node, or not
//! yet. So what one did not show it is asked for again once it had
//! [`PATIENCE`] to mend it, and only then it fails, until it shows it.
//! `specs/audit/audit.qnt` checks that a node that keeps what it is to, or
//! mends it in time, never fails, and that one that does not does.
//!
//! One that does not answer at all is another's business: the leader of the
//! meta shard has others keep what a keeper did that is silent.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use std::{fmt, io};

use futures_util::StreamExt as _;
use futures_util::stream;
use oleaph_client::{Audited, ChunkName, Direct, Part, Seats, Shards, Share};
use oleaph_consensus::NodeId;
use oleaph_shard::SpaceId;

use super::depot::Depot;
use super::marking::Marked;
use super::{AT_ONCE, blocking};

/// How long a node has to mend a part that it did not show, before it fails:
/// it looks for what it lacks each hour, and one that is to keep the parts
/// of another's disk has a day to pull them.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

/// How many chunks a round picks. With six keepers that each audit this many
/// an hour, each is asked for some 1,900 leaves a day: one that lacks a
/// hundredth of its parts passes a day with a chance of 1 in 10^8, and one
/// that lacks a thousandth of them with 1 in 7.
const SAMPLED: usize = 16;

/// The most parts that a node is suspected of lacking at once: these tell
/// enough of it.
const SUSPECTED: usize = 16;

/// What no one can know before a round of audits: 32 random bytes, which pick
/// what is asked for.
#[derive(Clone, Copy)]
pub struct Seed([u8; 32]);

/// Without the bytes: who reads them ahead knows what is asked for.
impl fmt::Debug for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Seed(..)")
    }
}

impl Seed {
    /// The seed of `random` bytes.
    #[must_use]
    pub const fn new(random: [u8; 32]) -> Self {
        Self(random)
    }

    /// Where the chunk named `name` comes in the order that the seed puts all
    /// in.
    fn turn(&self, name: ChunkName) -> [u8; 32] {
        *blake3::keyed_hash(&self.0, name.as_bytes()).as_bytes()
    }

    /// What picks the leaf that `node` is to show of its part of the chunk
    /// named `name`.
    fn draw(&self, name: ChunkName, node: NodeId) -> u64 {
        let mut hasher = blake3::Hasher::new_keyed(&self.0);
        let _hasher = hasher
            .update(name.as_bytes())
            .update(&node.get().to_le_bytes());
        let mut drawn = [0; 8];
        hasher.finalize_xof().fill(&mut drawn);
        u64::from_le_bytes(drawn)
    }
}

/// A part that a node is to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Charge {
    node: NodeId,
    name: ChunkName,
    part: Part,
}

/// How sure it is that a node lacks a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doubt {
    /// It did not show it at this moment, and may mend it still.
    Since(SystemTime),
    /// It did not even once it had time to.
    Sure,
}

impl Doubt {
    /// Whether to ask again at `now`.
    fn is_due(self, now: SystemTime) -> bool {
        match self {
            Self::Since(first) => now
                .duration_since(first)
                .is_ok_and(|since| since >= PATIENCE),
            Self::Sure => true,
        }
    }
}

/// The parts of a space's chunks that a node found others not to have, to
/// ask for again.
#[derive(Debug, Default)]
pub struct Doubts(BTreeMap<Charge, Doubt>);

impl Doubts {
    /// How many parts each node fails to show again and again.
    #[must_use]
    pub fn failing(&self) -> BTreeMap<NodeId, u64> {
        let mut failing = BTreeMap::new();
        let sure = self.0.iter().filter(|(_, doubt)| **doubt == Doubt::Sure);
        for (charge, _) in sure {
            let count: &mut u64 = failing.entry(charge.node).or_default();
            *count = count.saturating_add(1);
        }
        failing
    }

    /// Notes what was `found` of `charge` at `now`.
    fn note(&mut self, charge: Charge, found: Audited, now: SystemTime) {
        match found {
            Audited::Kept => drop(self.0.remove(&charge)),
            Audited::Lacking | Audited::Wrong => self.suspect(charge, now),
            // It says nothing of whether the node has it.
            Audited::Silent | _ => {}
        }
    }

    /// Notes that `charge` was not shown at `now`.
    fn suspect(&mut self, charge: Charge, now: SystemTime) {
        let of_node = self.0.keys().filter(|other| other.node == charge.node);
        let has_room = of_node.count() < SUSPECTED;
        if let Some(doubt) = self.0.get_mut(&charge) {
            if doubt.is_due(now) {
                *doubt = Doubt::Sure;
            }
        } else if has_room {
            let _new = self.0.insert(charge, Doubt::Since(now));
        }
    }
}

/// What a round of audits found of each node: how many parts of each kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Audits(BTreeMap<(NodeId, Audited), u64>);

impl Audits {
    /// How many parts each node was found to have, or not to.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, Audited, u64)> {
        let each = self.0.iter();
        each.map(|((node, found), count)| (*node, *found, *count))
    }

    /// Counts what was `found` of `node`.
    fn count(&mut self, node: NodeId, found: Audited) {
        let count = self.0.entry((node, found)).or_default();
        *count = count.saturating_add(1);
    }
}

/// Whom to ask about a chunk, and as which of its seats.
type Asked = BTreeMap<Charge, Seats>;

/// The audits that a node makes of the others.
#[derive(Debug)]
pub struct Auditing<'a, S> {
    shards: &'a S,
    depot: &'a Arc<Depot>,
    me: NodeId,
}

impl<'a, S: Shards> Auditing<'a, S> {
    /// The audits that the node `me`, which keeps chunks in `depot`, makes of
    /// the others, which it reaches through `shards`.
    #[must_use]
    pub const fn new(shards: &'a S, depot: &'a Arc<Depot>, me: NodeId) -> Self {
        Self { shards, depot, me }
    }

    /// Has the others show that they have their parts of some of the chunks
    /// that `marked` names, picked by `seed`, and of those that `doubts` has
    /// them asked for again, and notes there what they did not show.
    ///
    /// # Errors
    ///
    /// When it cannot read which chunks it keeps itself.
    pub async fn audit(
        &self,
        marked: &Marked,
        seed: Seed,
        doubts: &mut Doubts,
    ) -> io::Result<Audits> {
        let (space, now) = (marked.space(), marked.at());
        let depot = Arc::clone(self.depot);
        let kept = blocking(move || depot.kept(space)).await?;
        let named = kept.into_keys();
        let named: BTreeSet<ChunkName> = named.filter(|name| marked.marks().names(*name)).collect();
        let mut asked = BTreeMap::<ChunkName, Asked>::new();
        doubts.0.retain(|charge, doubt| {
            // What it is not to keep any more, or this node cannot tell of
            // any more, is no one's failure.
            let seats = named
                .contains(&charge.name)
                .then(|| self.seats(marked, charge.name));
            let seats = seats.and_then(|mut seats| seats.remove(charge));
            let is_kept = seats.is_some();
            if let Some(seats) = seats.filter(|_| doubt.is_due(now)) {
                let of_chunk = asked.entry(charge.name).or_default();
                let _new = of_chunk.insert(*charge, seats);
            }
            is_kept
        });
        for name in sampled(named, seed) {
            let seats = self.seats(marked, name);
            asked.entry(name).or_default().extend(seats);
        }
        let mut audits = Audits::default();
        let mut answers = stream::iter(asked)
            .map(|(name, asked)| self.ask(space, name, asked, seed))
            .buffer_unordered(AT_ONCE);
        while let Some(answered) = answers.next().await {
            for (charge, found) in answered {
                audits.count(charge.node, found);
                doubts.note(charge, found, now);
            }
        }
        Ok(audits)
    }

    /// The parts that others are to keep of the chunk named `name`.
    fn seats(&self, marked: &Marked, name: ChunkName) -> Asked {
        let direct = Direct::new(self.shards);
        let mut asked = Asked::new();
        for key in marked.marks().keys(name) {
            let Some(seats) = direct.seats(marked.space(), Some(key), name) else {
                continue;
            };
            let others = seats.nodes().filter(|node| *node != self.me);
            let of_node = |node| seats.part_of(node).map(|part| Charge { node, name, part });
            for charge in others.filter_map(of_node) {
                let _first = asked.entry(charge).or_insert_with(|| seats.clone());
            }
        }
        asked
    }

    /// Asks for what is `asked` of the chunk named `name`, and gives what was
    /// found of each. Of what this node cannot tell it finds nothing.
    async fn ask(
        &self,
        space: SpaceId,
        name: ChunkName,
        asked: Asked,
        seed: Seed,
    ) -> Vec<(Charge, Audited)> {
        let depot = Arc::clone(self.depot);
        let own = blocking(move || depot.shares(space, name)).await;
        // One that it cannot read is for its own mending.
        let own: Vec<Share> = own.unwrap_or_default();
        let direct = Direct::new(self.shards);
        let mut found = Vec::new();
        for (charge, seats) in asked {
            let whom = (charge.node, seed.draw(name, charge.node));
            let shown = direct.audit(&seats, &own, whom).await;
            found.extend(shown.map(|shown| (charge, shown)));
        }
        found
    }
}

/// [`SAMPLED`] of `names`, or all when there are fewer: the first in the order
/// of `seed`.
fn sampled(names: BTreeSet<ChunkName>, seed: Seed) -> Vec<ChunkName> {
    let mut names: Vec<ChunkName> = names.into_iter().collect();
    names.sort_by_cached_key(|name| seed.turn(*name));
    names.truncate(SAMPLED);
    names
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Audited, ChunkName, Part};
    use oleaph_consensus::NodeId;

    use super::{Charge, Doubt, Doubts, PATIENCE, SAMPLED, SUSPECTED, Seed, sampled};

    fn charge(node: u64, byte: u8) -> Charge {
        Charge {
            node: NodeId::new(node),
            name: ChunkName::of(&[byte]),
            part: Part::Whole,
        }
    }

    #[test]
    fn a_seed_picks_some_of_the_chunks_and_their_leaves() {
        let names: BTreeSet<ChunkName> = (0..100_u8).map(|byte| ChunkName::of(&[byte])).collect();
        let three: BTreeSet<ChunkName> = names.iter().copied().take(3).collect();
        let seeds = [1, 2].map(|byte| Seed::new([byte; 32]));
        let picked = seeds.map(|seed| sampled(names.clone(), seed));
        for few in &picked {
            assert_eq!(few.len(), SAMPLED);
        }
        assert_ne!(picked[0], picked[1], "each seed picks others");
        assert_eq!(sampled(three, seeds[0]).len(), 3, "all there are");
        let draws: BTreeSet<u64> = seeds
            .iter()
            .flat_map(|seed| {
                let [one, other] = [1, 2].map(|byte| ChunkName::of(&[byte]));
                [(one, 1), (one, 2), (other, 1)].map(|(name, id)| seed.draw(name, NodeId::new(id)))
            })
            .collect();
        assert_eq!(draws.len(), 6);
        assert_eq!(format!("{:?}", seeds[0]), "Seed(..)");
        assert!(draws.iter().any(|draw| *draw > u64::from(u32::MAX)));
    }

    //= docs/storage.md#audits
    //# A piece that could not be shown twice, a day or more apart, counts as
    //# failing.
    #[test]
    fn a_node_fails_once_it_had_a_day() {
        let first = SystemTime::UNIX_EPOCH + PATIENCE;
        let day = first + PATIENCE;
        let mut doubts = Doubts::default();
        let suspect = charge(1, 1);
        doubts.note(suspect, Audited::Silent, first);
        assert_eq!(doubts.0.len(), 0, "it may have it");
        doubts.note(suspect, Audited::Lacking, first);
        assert!(!Doubt::Since(first).is_due(SystemTime::UNIX_EPOCH));
        doubts.note(suspect, Audited::Wrong, day - Duration::from_nanos(1));
        assert_eq!(doubts.failing(), BTreeMap::new());
        doubts.note(suspect, Audited::Silent, day);
        assert_eq!(doubts.failing(), BTreeMap::new());
        doubts.note(suspect, Audited::Lacking, day);
        assert_eq!(doubts.failing(), BTreeMap::from([(NodeId::new(1), 1)]));
        doubts.note(suspect, Audited::Silent, day);
        assert_eq!(doubts.failing().len(), 1, "it did not show it since");
        doubts.note(suspect, Audited::Kept, day);
        assert_eq!(doubts.failing(), BTreeMap::new());
    }

    #[test]
    fn a_node_is_suspected_of_so_many_parts_at_most() {
        let mut doubts = Doubts::default();
        for days in [0, 1] {
            let now = SystemTime::UNIX_EPOCH + PATIENCE * days;
            for byte in 0..=u8::try_from(SUSPECTED).unwrap() {
                doubts.note(charge(1, byte), Audited::Lacking, now);
            }
            doubts.note(charge(2, 0), Audited::Lacking, now);
        }
        let failing = [(1, 16), (2, 1)].map(|(id, count)| (NodeId::new(id), count));
        assert_eq!(doubts.failing(), BTreeMap::from(failing));
    }
}
