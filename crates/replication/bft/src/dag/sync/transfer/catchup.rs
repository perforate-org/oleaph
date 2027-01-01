//! Taking the state at a certified checkpoint from the others, for a
//! replica too far behind to decide the blocks up to it: the others let
//! those blocks go once they kept the state.
//!
//! It asks for the [`Manifest`] first, which it checks against the
//! root the committee's word names, then for the chunks it lacks, a few at a time,
//! which it checks against the manifest: those the states it kept hold
//! already, it reads there. It asks each member in turn, so that one
//! that does not answer, or answers wrong, only slows it down.
//!
//! The keys it takes from the root of the tree over them down. The one
//! asked for a subtree names those it is made of, or gives its leaves if
//! they are few; either makes the hash that names the subtree, or is not
//! it. A subtree that its own tree holds just so it does not ask for, and
//! of one that it asks for it tells which small ones it has within: the
//! leaves of those are not sent. So it takes about what changed, however
//! the changes lie, and finds which of its own keys go as it does. This is
//! how Merkle trees are reconciled since Demers et al. (PODC 1987), and
//! how Ethereum's nodes heal their state.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem;

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::{Digest, Path, Twig};
use oleaph_storage::{Fielded, StateLeaves};

use super::spare::{Chunk, Spare};
use crate::checkpoint::{ChunkHash, Framed, Height, Manifest, Milestone, Part, Tips};
use crate::replica::{Between, Haul, Load, Near, Owns, Paged, Placed, Portion, Spooled};

/// How many parts it asks for at once: enough that a member far away need not
/// wait for the next ones to be asked for, and few enough that they are not
/// more bytes than one takes in at once.
const WINDOW: usize = 24;

/// How many bytes of leaves that came or were found together it keeps as one
/// at most: each has an entry in memory for as long as it takes the state.
const TOGETHER: usize = 1 << 20;

/// How many newer states it lets pass at most while it takes one.
const TERM: u32 = 64;

/// A subtree of the tree over the keys, found.
#[derive(Debug)]
enum Found {
    /// The replica's own tree has it.
    Own(Twig, Between),
    /// It took it.
    Taken(Twig, Spooled, Between),
}

impl Found {
    /// Has the replica look again for what goes before it.
    const fn doubt(&mut self) {
        match self {
            Self::Own(_, between) | Self::Taken(_, _, between) => *between = Between::Unsought,
        }
    }
}

/// A subtree to ask for.
#[derive(Debug)]
struct Wanted {
    hash: Digest,
    /// Where it lies, but for the whole tree.
    at: Option<Twig>,
    /// The keys the replica has there, from when it asks for it on.
    near: Option<Near>,
}

/// The keys of the state, as far as the replica took them in.
#[derive(Debug, Default)]
struct Keys {
    /// The subtrees to ask for, by the way to each.
    wanted: BTreeMap<Path, Wanted>,
    /// Those it has, likewise: in the order of their keys.
    found: BTreeMap<Path, Found>,
    /// What it took for a state it gave up for this one.
    spare: Spare,
    /// The height of the replica when it had what it was found to have, if it
    /// was sure then.
    by: Option<Height>,
}

impl Keys {
    /// Wants all of the tree over the keys of the state of `manifest`, and hands
    /// over the chunks of that which it took before, by index.
    fn start(&mut self, manifest: &Manifest) -> BTreeMap<u32, Chunk> {
        let hash = manifest.keys();
        // A tree of no keys has no subtree to ask for.
        if Twig::root(&[]) != Some(hash) {
            let (at, near) = (None, None);
            let _new = self.wanted.insert(Path::TOP, Wanted { hash, at, near });
        }
        self.spare.chunks(manifest)
    }

    /// Has the chunk `bytes` of the name `name` wait where the leaves do.
    fn wait_chunk(&mut self, name: ChunkHash, bytes: Vec<u8>) -> Chunk {
        self.spare.wait_chunk(name, bytes)
    }

    /// Has the subtree `twig` at `way` as `own` does, or as what it took
    /// before, or else wants it.
    fn want(&mut self, way: Path, twig: Twig, own: &impl Owns) {
        let found = self.seek(way, twig, own);
        self.found.extend(found.into_iter().flatten());
    }

    /// The subtree `twig` at `way` as `own` has it, or as what it took before:
    /// or else it wants it.
    fn seek(&mut self, way: Path, twig: Twig, own: &impl Owns) -> Option<Vec<(Path, Found)>> {
        if own.holds(&twig) {
            return Some(vec![(way, Found::Own(twig, Between::Unsought))]);
        }
        let Some(taken) = self.spare.take(&twig) else {
            let hash = twig.hash();
            let (at, near) = (Some(twig), None);
            let _new = self.wanted.insert(way, Wanted { hash, at, near });
            return None;
        };
        let (twigs, leaves): (Vec<_>, Vec<_>) = taken.into_iter().unzip();
        let ways = below(&twigs);
        let each = twigs.into_iter().zip(leaves).zip(&ways);
        let found = each.map(|((part, held), on)| {
            let found = Found::Taken(part, held, Between::Unsought);
            (way.then(on), found)
        });
        Some(found.collect())
    }

    /// Notes `found`, which makes the subtree at `way`: as one if it took all
    /// of it and that is not much.
    fn note(&mut self, way: &Path, found: Vec<(Path, Found)>) {
        match self.joined(&found) {
            Some(one) => drop(self.found.insert(way.clone(), one)),
            None => self.found.extend(found),
        }
    }

    /// `found`, which makes a subtree, as one.
    fn joined(&mut self, found: &[(Path, Found)]) -> Option<Found> {
        let taken = found.iter().map(|(_, found)| match found {
            Found::Taken(twig, leaves, between) => Some((twig, leaves, *between)),
            Found::Own(..) => None,
        });
        let taken = taken.collect::<Option<Vec<_>>>()?;
        let sizes = taken.iter().map(|(_, leaves, _)| leaves.weigh());
        if taken.len() < 2 || sizes.fold(0, usize::saturating_add) > TOGETHER {
            return None;
        }
        let twigs: Vec<Twig> = taken.iter().map(|(twig, ..)| (*twig).clone()).collect();
        let whole = Twig::bundle(&twigs, 1).pop()?;
        let leaves: Vec<&Spooled> = taken.iter().map(|(_, leaves, _)| *leaves).collect();
        let leaves = self.spare.join(&whole, &leaves)?;
        let between = taken.iter().map(|(.., between)| *between).max()?;
        Some(Found::Taken(whole, leaves, between))
    }

    /// The ways to the subtrees to ask for.
    fn lacking(&self) -> impl Iterator<Item = &Path> {
        self.wanted.keys()
    }

    /// Looks for what it has of the subtree it asks for at `way`, as `own`
    /// says.
    fn tips(&mut self, way: &Path, own: &impl Owns) -> Tips {
        self.follow(own);
        let is_sure = self.by.is_some();
        let Some(wanted) = self.wanted.get_mut(way) else {
            return Tips::default();
        };
        let Some(twig) = &wanted.at else {
            return Tips::default();
        };
        wanted.near = is_sure.then(|| own.near(twig)).flatten();
        let spare = self.spare.tips(twig);
        match &wanted.near {
            Some(near) => Tips::of(near.tips().chain(spare)),
            None => Tips::of(own.tips(twig).into_iter().chain(spare)),
        }
    }

    /// Goes by what `own` has now. Once that went on, it is sure of nothing it
    /// was found to have until it [settles](Self::settle): to look at all of
    /// it for each height that its ledger goes on to would hold those up.
    fn follow(&mut self, own: &impl Owns) {
        let now = own.at();
        let has_some = !self.found.is_empty();
        if self.by == now || (has_some && self.by.is_none()) {
            return;
        }
        self.by = now.filter(|_| !has_some);
        self.doubt();
    }

    /// Has it look again for what goes before each part.
    fn doubt(&mut self) {
        self.found.values_mut().for_each(Found::doubt);
        for wanted in self.wanted.values_mut() {
            wanted.near = None;
        }
    }

    /// Has what it says `own` has be what that has now.
    fn settle(&mut self, own: &impl Owns) {
        self.follow(own);
        if self.by.is_none() {
            self.doubt();
            self.check(own);
            self.by = own.at();
        }
    }

    /// Takes in `portions`, if they make the one wanted at `way`, of which
    /// `own` has some. Says whether they do.
    fn portions(&mut self, way: &Path, portions: Vec<Portion>, own: &impl Owns) -> bool {
        let Some(pieces) = pieces(portions) else {
            return false;
        };
        // The one it asked for by its hash alone tells it nothing.
        if matches!(pieces[..], [(_, None)]) {
            return false;
        }
        let twigs: Vec<Twig> = pieces.iter().map(|(twig, _)| twig.clone()).collect();
        let hash = Twig::root(&twigs);
        if hash.is_none() || self.wanted.get(way).map(|wanted| wanted.hash) != hash {
            return false;
        }
        self.follow(own);
        let near = self.wanted.remove(way).and_then(|wanted| wanted.near);
        // The last label of the part before, if that is sure to be there.
        let mut before: Option<Vec<u8>> = None;
        let (mut all, mut is_whole) = (Vec::new(), true);
        for ((twig, leaves), below) in pieces.into_iter().zip(&below(&twigs)) {
            let on = way.then(below);
            let last = twig.last().to_vec();
            let between = |is_in: &dyn Fn(&[u8]) -> bool| match (&near, &before) {
                (Some(near), Some(before)) => near.between(before, &last, is_in),
                (None, _) | (_, None) => Between::Unsought,
            };
            let found = if let Some(leaves) = leaves {
                let between = between(&|label| names(&leaves, label));
                let leaves = self.spare.wait(&twig, leaves);
                Found::Taken(twig, leaves, between)
            } else if near.as_ref().is_some_and(|near| near.holds(&twig)) {
                let between = between(&|label| label >= twig.first());
                Found::Own(twig, between)
            } else {
                let found = self.seek(on, twig, own);
                is_whole &= found.is_some();
                all.extend(found.into_iter().flatten());
                before = None;
                continue;
            };
            all.push((on, found));
            before = Some(last);
        }
        if is_whole {
            self.note(way, all);
        } else {
            self.found.extend(all);
        }
        true
    }

    /// Wants each that its own tree had again, which gets those that, as `own`
    /// says, it has no more: it went on meanwhile.
    fn check(&mut self, own: &impl Owns) {
        let found = mem::take(&mut self.found).into_iter();
        let (had, taken): (BTreeMap<_, _>, _) =
            found.partition(|(_, found)| matches!(found, Found::Own(..)));
        self.found = taken;
        for (way, one) in had {
            if let Found::Own(twig, _) = one {
                self.want(way, twig, own);
            }
        }
    }

    /// What makes the replica's own keys these, and the height it was at.
    fn loads(self) -> (Option<Height>, Vec<Placed>) {
        let loads = self.found.into_values().map(|found| match found {
            Found::Own(twig, between) => (between, Load::Own(twig)),
            Found::Taken(twig, leaves, between) => (between, Load::Taken(twig, leaves)),
        });
        (self.by, loads.collect())
    }

    /// What it took.
    fn into_spare(mut self) -> Spare {
        for found in self.found.into_values() {
            if let Found::Taken(twig, leaves, _) = found {
                self.spare.put(twig, leaves);
            }
        }
        self.spare
    }
}

/// Whether one of `leaves`, which are in order, has the label `label`.
fn names(leaves: &StateLeaves, label: &[u8]) -> bool {
    let at = leaves.binary_search_by(|(held, _)| held.as_slice().cmp(label));
    at.is_ok()
}

/// The way to each of `twigs`, side by side, from the top of the subtree they
/// make.
fn below(twigs: &[Twig]) -> Vec<Path> {
    Twig::unfold(twigs).map_or_else(|| vec![Path::TOP], |(_, ways)| ways)
}

/// `portions` as small subtrees, side by side, each with its leaves if they
/// came: `None` when some are no leaves.
///
/// To hash what the leaves hold takes most of the time that taking a state
/// does, so several threads do.
fn pieces(portions: Vec<Portion>) -> Option<Vec<(Twig, Option<StateLeaves>)>> {
    let piece = |portion| {
        Some(match portion {
            Portion::Twig(twig) => (twig, None),
            Portion::Leaves(leaves) => (Twig::over(&leaves, Fielded::named)?, Some(leaves)),
        })
    };
    let hands = oleaph_hands::most();
    let some = portions
        .len()
        .div_ceil(hands.get().saturating_mul(2))
        .max(1);
    let mut portions = portions.into_iter();
    let chunks = std::iter::from_fn(|| {
        let chunk: Vec<_> = portions.by_ref().take(some).collect();
        (!chunk.is_empty()).then_some(chunk)
    });
    let pieces = oleaph_hands::split(chunks.collect(), hands, |chunk| {
        let chunk: Option<Vec<_>> = chunk.into_iter().map(piece).collect();
        chunk.ok_or(())
    });
    Some(pieces.ok()?.into_iter().flatten().collect())
}

/// A part it lacks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Lacked {
    Manifest,
    Chunk(u32),
    Keys(Path),
}

/// How the parts of a state come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pace {
    /// So many since it last looked whether some were lost.
    Coming(usize),
    /// None did yet, or between its last looks and since.
    Stalled,
}

/// The state at a certified checkpoint, as far as the replica took it
/// in, with the committee's word for it, `C`.
#[derive(Debug)]
pub(crate) struct Catchup<C> {
    certificate: C,
    /// The state the committee's word names.
    state: Milestone,
    manifest: Option<Manifest>,
    chunks: BTreeMap<u32, Chunk>,
    keys: Keys,
    /// The parts asked for and not yet taken in.
    asked: BTreeSet<Lacked>,
    pace: Pace,
    /// The heights of the newer states it was shown and passed over for this
    /// one: the last, and how many.
    passed: (Height, u32),
    /// How many asks it sent, to ask each member in turn.
    turn: usize,
}

impl<C> Catchup<C> {
    /// Starts taking `state`, which `certificate` certifies, with what it
    /// took of others, `spare`.
    pub(crate) fn new(certificate: C, state: Milestone, spare: Spare) -> Self {
        Self {
            certificate,
            state,
            manifest: None,
            chunks: BTreeMap::new(),
            keys: Keys {
                spare,
                ..Keys::default()
            },
            asked: BTreeSet::new(),
            pace: Pace::Stalled,
            passed: (state.height(), 0),
            turn: 0,
        }
    }

    /// What it took, for another state.
    pub(crate) fn into_spare(self) -> Spare {
        let mut spare = self.keys.into_spare();
        let names = self.manifest.iter().flat_map(Manifest::names);
        let mut chunks = self.chunks;
        let chunks = (0..)
            .zip(names)
            .filter_map(|(index, name)| Some((name, chunks.remove(&index)?)));
        spare.add(chunks);
        spare
    }

    /// The committee's word for the state.
    pub(crate) const fn certificate(&self) -> &C {
        &self.certificate
    }

    /// The height of the checkpoint.
    pub(crate) const fn height(&self) -> Height {
        self.state.height()
    }

    /// The state it takes.
    pub(crate) const fn state(&self) -> Milestone {
        self.state
    }

    /// Forgets what it asked for, so that it asks again, if nothing came
    /// since the last time: the answers may have been lost. While some come,
    /// the others are on their way, and one that has much to send would only
    /// have more to do if it were asked twice.
    pub(crate) fn again(&mut self) {
        self.pace = match self.pace {
            Pace::Coming(1..) => Pace::Coming(0),
            Pace::Coming(0) | Pace::Stalled => {
                self.asked.clear();
                Pace::Stalled
            }
        };
    }

    /// The height a state must be after to be worth taking in place of this
    /// one.
    pub(crate) const fn passes(&self) -> Height {
        self.passed.0
    }

    /// Whether to go on with this state though the shard kept a newer one,
    /// at `newer`. The others hold this one as long as someone takes it, and
    /// of the next it takes only what changed: were it to go over to each new
    /// one, it would be looking through what it has over and over, and never
    /// be done with a large one. It gives this one up once no part comes, or
    /// after [`TERM`] newer ones.
    pub(crate) fn outlasts(&mut self, newer: Height) -> bool {
        let (_, count) = self.passed;
        let outlasts = self.pace != Pace::Stalled && count < TERM;
        if outlasts {
            self.passed = (newer, count.saturating_add(1));
        }
        outlasts
    }

    /// Notes that `part` came.
    fn came(&mut self, part: &Lacked) {
        let before = match self.pace {
            Pace::Coming(before) => before,
            Pace::Stalled => 0,
        };
        self.pace = Pace::Coming(before.saturating_add(1));
        let _asked = self.asked.remove(part);
    }

    /// The parts it lacks, in the order it asks for them.
    fn parts(&self) -> impl Iterator<Item = Lacked> + '_ {
        let first = self.manifest.is_none().then_some(Lacked::Manifest);
        let chunks = self.lacking().map(|(index, _)| Lacked::Chunk(index));
        let keys = self.keys.lacking().cloned().map(Lacked::Keys);
        first.into_iter().chain(chunks).chain(keys)
    }

    /// The parts to ask `members` for next, each in turn: `own` has what its own
    /// tree does.
    pub(crate) fn asks(&mut self, members: &[NodeId], own: &impl Owns) -> Vec<(NodeId, Part)> {
        let room = WINDOW.saturating_sub(self.asked.len());
        let parts: Vec<Lacked> = self
            .parts()
            .filter(|part| !self.asked.contains(part))
            .take(room)
            .collect();
        self.asked.extend(parts.iter().cloned());
        parts
            .into_iter()
            .filter_map(|part| {
                let member = *members.get(self.turn.checked_rem(members.len())?)?;
                self.turn = self.turn.wrapping_add(1);
                let part = match part {
                    Lacked::Manifest => Part::Manifest,
                    Lacked::Chunk(index) => Part::Chunk(index),
                    Lacked::Keys(way) => {
                        let tips = self.keys.tips(&way, own);
                        Part::Keys(way, tips)
                    }
                };
                Some((member, part))
            })
            .collect()
    }

    /// Takes in `manifest` of the state at `height`, if it is the one the
    /// certificate names, and says whether it was.
    pub(crate) fn manifest(&mut self, height: Height, manifest: Manifest) -> bool {
        let named = self.manifest.is_none()
            && height == self.height()
            && manifest.root() == self.state.root();
        if named {
            self.came(&Lacked::Manifest);
            self.chunks = self.keys.start(&manifest);
            self.manifest = Some(manifest);
        }
        named
    }

    /// The chunks it still lacks, by index, with their hashes, once it has
    /// the manifest.
    pub(crate) fn lacking(&self) -> impl Iterator<Item = (u32, ChunkHash)> + '_ {
        self.manifest
            .iter()
            .flat_map(|manifest| (0_u32..).zip(manifest.names()))
            .filter(|(index, _)| !self.chunks.contains_key(index))
    }

    /// Takes in `bytes`, if they are chunk `index` of the state at
    /// `height`, and says whether they were.
    pub(crate) fn chunk(&mut self, height: Height, index: u32, bytes: Vec<u8>) -> bool {
        let manifest = self.manifest.as_ref();
        let manifest = manifest.filter(|_| height == self.height());
        let manifest = manifest.filter(|manifest| manifest.holds(index, &bytes));
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        let name = manifest.and_then(|manifest| manifest.names().nth(at));
        if let Some(name) = name {
            self.came(&Lacked::Chunk(index));
            let chunk = self.keys.wait_chunk(name, bytes);
            drop(self.chunks.insert(index, chunk));
        }
        name.is_some()
    }

    /// Takes in `portions`, if they make the subtree `way` leads to over the
    /// keys of the state at `height`, and says whether they did. `own` has
    /// what its own tree does.
    pub(crate) fn portions(
        &mut self,
        (height, way): (Height, Path),
        portions: Vec<Portion>,
        own: &impl Owns,
    ) -> bool {
        let named = height == self.height() && self.keys.portions(&way, portions, own);
        if named {
            self.came(&Lacked::Keys(way));
        }
        named
    }

    /// The certificate and the state it certifies, once every part is in,
    /// and its own tree has what it had, as `own` says; or else itself.
    pub(crate) fn finish(mut self, own: &impl Owns) -> Result<(C, Haul), Box<Self>> {
        if self.parts().next().is_some() {
            return Err(Box::new(self));
        }
        self.keys.settle(own);
        if self.parts().next().is_some() {
            return Err(Box::new(self));
        }
        let Ok(framed) = self.gathered() else {
            // What it took cannot be read.
            let spare = self.keys.into_spare();
            return Err(Box::new(Self::new(self.certificate, self.state, spare)));
        };
        let (by, loads) = self.keys.loads();
        Ok((self.certificate, Haul::placed(framed, by, loads)))
    }

    /// Its chunks but those of the graph, framed, those of the graph, and the
    /// root of the tree over its keys.
    fn gathered(&self) -> io::Result<(Vec<u8>, Vec<Paged>, Digest)> {
        let manifest = self.manifest.as_ref().ok_or_else(Haul::another)?;
        let mut chunks = self.chunks.values();
        let own = chunks.by_ref().take(manifest.chunks().len());
        let own = own.map(Spooled::read).collect::<io::Result<Vec<_>>>()?;
        let pages = manifest.pages().iter().copied().zip(chunks.cloned());
        Ok((Framed::frame(&own)?, pages.collect(), manifest.keys()))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::{Digest, Path, Tree, Twig};
    use oleaph_graph::{Change, Partitions, Renewal, Roots, Vgp};
    use oleaph_shard::ShardState;
    use oleaph_storage::{
        Command, Fielded, FieldedState, Housing as _, Mend, Retention, StateLeaves, Stock, Version,
        WriteBatch,
    };
    use proptest::prelude::*;

    use super::super::spare::RUN;
    use super::{Catchup, Spare, TERM, TOGETHER, WINDOW};
    use crate::checkpoint::{Framed, Height, Manifest, Milestone, Part};
    use crate::fixture::{Tick, ingress, order, vouchers};
    use crate::replica::{
        Between, Haul, KeysIn, Larder, Ledger, Load, Near, Owns, Placed, Portion, Slack, Spool,
    };

    /// The manifest of `chunks`.
    fn manifest(chunks: &[Vec<u8>]) -> Manifest {
        Manifest::over(
            chunks.iter().map(Vec::as_slice),
            Vec::new(),
            Twig::root(&[]).unwrap(),
        )
    }

    /// A state of thirty chunks, and the committee's word for it.
    fn state() -> (Vec<Vec<u8>>, (&'static str, Milestone)) {
        let bytes: Vec<Vec<u8>> = (0_u8..30).map(|chunk| vec![chunk; 100]).collect();
        let root = manifest(&bytes).root();
        (bytes, ("certified", Milestone::new(Height::new(9), root)))
    }

    fn wanted(asks: &[(NodeId, Part)]) -> Vec<Part> {
        asks.iter().map(|(_, part)| part.clone()).collect()
    }

    #[test]
    fn it_takes_the_manifest_then_the_chunks_and_checks_both() {
        let (chunks, (certificate, named)) = state();
        let manifest = manifest(&chunks);
        let members = [NodeId::new(1), NodeId::new(2), NodeId::new(3)];
        let mut catchup = Catchup::new(certificate, named, Spare::default());
        assert_eq!(catchup.height(), Height::new(9), "its height");
        let first = catchup.asks(&members, &none);
        assert_eq!(wanted(&first), vec![Part::Manifest], "the manifest first");
        assert!(catchup.asks(&members, &none).is_empty(), "asked once");
        catchup.again();
        assert_eq!(
            wanted(&catchup.asks(&members, &none)),
            vec![Part::Manifest],
            "again"
        );

        let other = Manifest::over([b"another state".as_slice()], Vec::new(), manifest.keys());
        assert!(!catchup.manifest(Height::new(9), other), "another root");
        assert!(
            !catchup.manifest(Height::new(8), manifest.clone()),
            "another height"
        );
        assert!(
            catchup.manifest(Height::new(9), manifest.clone()),
            "the one"
        );
        assert!(!catchup.manifest(Height::new(9), manifest), "only once");

        let asks = catchup.asks(&members, &none);
        let parts = wanted(&asks);
        assert_eq!(parts.len(), WINDOW, "a window of chunks");
        let askees: Vec<NodeId> = asks.iter().map(|(to, _)| *to).collect();
        assert!(
            members.iter().all(|member| askees.contains(member)),
            "each in turn"
        );
        assert!(
            catchup.asks(&members, &none).is_empty(),
            "the window is full"
        );

        assert!(
            !catchup.chunk(Height::new(9), 0, b"garbage".to_vec()),
            "checked"
        );
        assert!(
            !catchup.chunk(Height::new(8), 0, chunks[0].clone()),
            "another height"
        );
        for (index, chunk) in (0_u32..).zip(&chunks) {
            assert!(
                catchup.chunk(Height::new(9), index, chunk.clone()),
                "{index}"
            );
            let more = catchup.asks(&members, &none);
            assert!(
                wanted(&more)
                    .iter()
                    .all(|part| matches!(part, Part::Chunk(at) if *at > index)),
                "only missing ones"
            );
        }
        assert!(catchup.parts().next().is_none(), "all of it");
        let (certified, haul) = catchup.finish(&none).unwrap();
        assert_eq!(certified, "certified", "the certificate");
        assert_eq!(haul.framed(), Framed::frame(&chunks).unwrap(), "the state");
        assert_eq!(haul.parts().count(), 0, "no keys");
    }

    /// A state of the chunks `own` and `graph`: its chunks and its manifest.
    fn beside(own: &[&[u8]], graph: &Partitions) -> (Vec<Vec<u8>>, Manifest) {
        let list = Roots::of(graph).chunks(graph);
        let pages = list.iter().map(|listed| graph.chunk_from(listed.from()));
        let own = own.iter().copied();
        let mut chunks: Vec<_> = own.clone().map(<[u8]>::to_vec).collect();
        chunks.extend(pages.map(Option::unwrap));
        (chunks, Manifest::over(own, list, Twig::root(&[]).unwrap()))
    }

    /// Adds `count` vertices to `graph`.
    fn grow(graph: &mut Partitions, count: usize) {
        for _ in 0..count {
            let (vgp, labels) = (Vgp::new(3), Vec::new());
            let _added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
        }
    }

    #[test]
    fn it_keeps_the_chunks_it_took_for_the_next_state() {
        let members = [NodeId::new(1)];
        let [nine, ten] = [9, 10].map(Height::new);
        let mut graph = Partitions::default();
        grow(&mut graph, 150_000);
        let before = graph.clone();
        let (chunks, first) = beside(&[b"own", b"both"], &before);
        grow(&mut graph, 1);
        let (later, second) = beside(&[b"new", b"both"], &graph);
        let dir = tempfile::tempdir().unwrap();
        let spare = Spare::new(Spool::new(dir.path().join("taking")));
        let named = |height, manifest: &Manifest| Milestone::new(height, manifest.root());
        let mut taking = Catchup::new("first", named(nine, &first), spare);
        assert!(taking.manifest(nine, first.clone()));
        for (index, chunk) in (0..).zip(&chunks).skip(1) {
            assert!(!taking.chunk(nine, 0, chunk.clone()), "another");
            assert!(taking.chunk(nine, index, chunk.clone()), "{index}");
        }
        let mut next = Catchup::new("next", named(ten, &second), taking.into_spare());
        assert_eq!(wanted(&next.asks(&members, &none)), [Part::Manifest]);
        assert!(next.manifest(ten, second.clone()));
        let had: Vec<_> = first.names().collect();
        let lacks = (0_u32..).zip(second.names());
        let lacks = lacks.filter(|(_, name)| !had.contains(name));
        let lacks: Vec<u32> = lacks.map(|(index, _)| index).collect();
        assert!(lacks.len() > 1 && lacks.len() < later.len() - 1, "some");
        let asked: Vec<_> = lacks.iter().copied().map(Part::Chunk).collect();
        assert_eq!(wanted(&next.asks(&members, &none)), asked, "no other");
        for (index, chunk) in (0..).zip(&later) {
            if lacks.contains(&index) {
                assert!(next.chunk(ten, index, chunk.clone()));
            }
        }
        let (_, haul) = next.finish(&none).unwrap();
        assert_eq!(haul.manifest().unwrap(), second);
        assert_eq!(haul.framed(), Framed::frame(&later[..2]).unwrap());
        for held in [Partitions::default(), before] {
            let taken = haul.graph(|list| Renewal::new(&held, &Roots::of(&held), list));
            let taken = taken.unwrap();
            assert_eq!(taken.0, graph);
            assert_eq!(taken.1.root(), Roots::of(&graph).root());
        }
    }

    #[test]
    fn it_asks_twice_only_when_nothing_comes() {
        let (chunks, (certificate, named)) = state();
        let mut catchup = Catchup::new(certificate, named, Spare::default());
        assert!(catchup.manifest(Height::new(9), manifest(&chunks)));
        catchup.again();
        let first = wanted(&catchup.asks(&[NodeId::new(1)], &none));
        assert_eq!(first.len(), WINDOW);
        assert!(catchup.chunk(Height::new(9), 1, chunks[1].clone()));
        catchup.again();
        let next = wanted(&catchup.asks(&[NodeId::new(1)], &none));
        assert_eq!(next, [Part::Chunk(24)], "the others may be on their way");
        catchup.again();
        let lost = wanted(&catchup.asks(&[NodeId::new(1)], &none));
        assert_eq!(lost.len(), WINDOW, "none came");
        assert_eq!(lost[..2], [Part::Chunk(0), Part::Chunk(2)]);
    }

    #[test]
    fn it_goes_on_with_a_state_while_that_comes() {
        let (chunks, (certificate, named)) = state();
        let members = [NodeId::new(1)];
        let mut catchup = Catchup::new(certificate, named, Spare::default());
        assert_eq!(catchup.passes(), named.height());
        let newer = |more: u64| Height::new(named.height().get() + more);
        assert!(!catchup.outlasts(newer(1)), "nothing came yet");
        assert_eq!(catchup.passes(), named.height());
        assert_eq!(wanted(&catchup.asks(&members, &none)), vec![Part::Manifest]);
        assert!(catchup.manifest(named.height(), manifest(&chunks)));
        assert!(catchup.outlasts(newer(1)), "some came");
        assert_eq!(catchup.passes(), newer(1), "that one it knows");
        catchup.again();
        assert!(catchup.outlasts(newer(2)), "since it last looked");
        catchup.again();
        assert!(!catchup.outlasts(newer(3)), "no more since");
        assert_eq!(catchup.passes(), newer(2));
        assert!(catchup.chunk(named.height(), 0, chunks[0].clone()));
        for more in 3..=u64::from(TERM) {
            assert!(catchup.outlasts(newer(more)), "some came");
        }
        let last = newer(u64::from(TERM) + 1);
        assert!(!catchup.outlasts(last), "it takes that for too long");
    }

    #[test]
    fn it_finishes_only_with_every_chunk() {
        let (chunks, (certificate, named)) = state();
        let catchup = Catchup::new(certificate, named, Spare::default());
        let Err(mut catchup) = catchup.finish(&none) else {
            panic!("no manifest yet");
        };
        assert!(catchup.manifest(Height::new(9), manifest(&chunks)), "taken");
        assert!(catchup.chunk(Height::new(9), 0, chunks[0].clone()), "one");
        assert!(catchup.finish(&none).is_err(), "one chunk is not all");
    }

    /// The parts of `haul`, all of which can be read.
    fn parts(haul: &Haul) -> Vec<Mend> {
        haul.parts().map(Result::unwrap).collect()
    }

    /// It has nothing.
    fn none(_: &Twig) -> bool {
        false
    }

    /// Each by its hash.
    fn by_hash(twigs: &[Twig]) -> Vec<Portion> {
        twigs.iter().cloned().map(Portion::Twig).collect()
    }

    /// The leaves, all in one.
    fn whole_of(leaves: StateLeaves) -> Vec<Portion> {
        vec![Portion::Leaves(leaves)]
    }

    const HEIGHT: Height = Height::new(9);

    /// The versions of a key that version `at` alone wrote, encoded.
    fn wrote(at: u8) -> Vec<u8> {
        [&[1, 0, 0, 0, at, 0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 4]].concat()
    }

    /// The versions of a key whose only value is so long that they are `len`
    /// bytes, encoded.
    fn version_of(len: usize) -> Vec<u8> {
        let short = wrote(1);
        let value = len - short.len();
        let (head, _) = short.split_at(short.len() - 4);
        let value_len = u32::try_from(value).unwrap().to_le_bytes();
        [head, &value_len, &vec![7; value]].concat()
    }

    /// `count` keys that version `content` wrote.
    fn leaves(count: u8, content: u8) -> StateLeaves {
        (0..count).map(|key| (vec![key], wrote(content))).collect()
    }

    /// Starts taking the state of the keys `leaves`, and takes in all of
    /// it but those.
    fn taking(leaves: &StateLeaves, spare: Spare) -> Catchup<()> {
        let keys = Twig::over(leaves, Fielded::named).unwrap().hash();
        let manifest = Manifest::over([b"head".as_slice()], Vec::new(), keys);
        let state = Milestone::new(HEIGHT, manifest.root());
        let mut catchup = Catchup::new((), state, spare);
        assert!(catchup.manifest(HEIGHT, manifest));
        assert!(catchup.chunk(HEIGHT, 0, b"head".to_vec()));
        catchup
    }

    /// Those of `leaves` in runs of `each`, as subtrees, if they are, with
    /// the way to each.
    fn cut(leaves: &StateLeaves, each: usize) -> (Vec<Twig>, Vec<Path>) {
        let runs = leaves.chunks(each);
        let twigs: Vec<_> = runs
            .filter_map(|run| Twig::over(run, Fielded::named))
            .collect();
        let (_, ways) = Twig::unfold(&twigs).unwrap();
        (twigs, ways)
    }

    /// The ways to the subtrees it asks for.
    fn ways<C>(catchup: &mut Catchup<C>) -> Vec<Path> {
        let asks = catchup.asks(&[NodeId::new(1)], &none);
        let ways = asks.into_iter().map(|(_, part)| match part {
            Part::Keys(way, _) => way,
            Part::Manifest | Part::Chunk(_) => panic!("it has the rest"),
        });
        ways.collect()
    }

    #[test]
    fn it_takes_the_keys_from_the_root_down_and_checks_each() {
        let whole = leaves(16, 1);
        let mut catchup = taking(&whole, Spare::default());
        assert_eq!(ways(&mut catchup), [Path::TOP], "the root first");
        let (twigs, below) = cut(&whole, 4);
        let (others, _) = cut(&leaves(16, 2), 4);
        let top = || (HEIGHT, Path::TOP);
        assert!(!catchup.portions(top(), by_hash(&others), &none), "others");
        assert!(!catchup.portions(top(), Vec::new(), &none), "none");
        let elsewhere = (Height::new(8), Path::TOP);
        assert!(
            !catchup.portions(elsewhere, by_hash(&twigs), &none),
            "height"
        );
        assert!(ways(&mut catchup).is_empty(), "still asked for");
        // The second its own tree has.
        let own = |twig: &Twig| *twig == twigs[1];
        assert!(catchup.portions(top(), by_hash(&twigs), &own));
        assert!(!catchup.portions(top(), by_hash(&twigs), &own), "once");
        let rest = [0, 2, 3].map(|at| below[at].clone());
        assert_eq!(ways(&mut catchup), rest, "those it lacks");
        let run = |at: usize| whole[at * 4..][..4].to_vec();
        assert!(
            !catchup.portions((HEIGHT, rest[0].clone()), whole_of(run(2)), &none),
            "others"
        );
        assert!(
            !catchup.portions((HEIGHT, rest[0].clone()), whole_of(Vec::new()), &none),
            "none"
        );
        let before = (Height::new(8), rest[0].clone());
        assert!(!catchup.portions(before, whole_of(run(0)), &none), "height");
        // In any order.
        for at in [3, 0] {
            assert!(catchup.portions((HEIGHT, below[at].clone()), whole_of(run(at)), &none));
        }
        let mut catchup = *catchup.finish(&own).unwrap_err();
        assert!(catchup.portions((HEIGHT, below[2].clone()), whole_of(run(2)), &none));
        // Its own tree went on meanwhile.
        let mut catchup = *catchup.finish(&none).unwrap_err();
        assert_eq!(ways(&mut catchup), [below[1].clone()], "it lacks it now");
        assert!(catchup.portions((HEIGHT, below[1].clone()), whole_of(run(1)), &none));
        let ((), haul) = catchup.finish(&none).unwrap();
        let all: Vec<_> = (0..4).map(|at| Mend::Are(run(at))).collect();
        assert_eq!(parts(&haul), all, "in the order of the keys");
        assert_eq!(
            haul.keys(),
            Twig::over(&whole, Fielded::named).unwrap().hash()
        );
    }

    #[test]
    fn what_came_together_it_keeps_as_one_unless_it_lacks_some_or_it_is_much() {
        let portions = |leaves: &StateLeaves| {
            let runs = leaves.chunks(4);
            runs.map(|run| Portion::Leaves(run.to_vec()))
                .collect::<Vec<_>>()
        };
        let kept = |catchup: &Catchup<()>| catchup.keys.found.len();
        let dir = tempfile::tempdir().unwrap();
        for spool in [Spool::default(), Spool::new(dir.path().join("taking"))] {
            let whole = leaves(16, 1);
            let mut catchup = taking(&whole, Spare::new(spool));
            assert!(catchup.portions((HEIGHT, Path::TOP), portions(&whole), &none));
            assert_eq!(kept(&catchup), 1, "as one");
            let ((), haul) = catchup.finish(&none).unwrap();
            assert_eq!(parts(&haul), [Mend::Are(whole)]);
        }
        // Its first half it still lacks: what came is the other alone.
        let whole = leaves(16, 1);
        let (halves, below) = cut(&whole, 8);
        let mut came = portions(&whole);
        drop(came.splice(..2, [Portion::Twig(halves[0].clone())]));
        let mut catchup = taking(&whole, Spare::default());
        assert!(catchup.portions((HEIGHT, Path::TOP), came, &none));
        assert_eq!(kept(&catchup), 2);
        let first = whole_of(whole[..8].to_vec());
        assert!(catchup.portions((HEIGHT, below[0].clone()), first, &none));
        let ((), haul) = catchup.finish(&none).unwrap();
        let all = [0..8, 8..12, 12..16].map(|run| Mend::Are(whole[run].to_vec()));
        assert_eq!(parts(&haul), all, "in the order of the keys");
        // So many bytes together, a label of one among them for each leaf.
        for (more, entries) in [(0, 1), (1, 4)] {
            let mut large: StateLeaves = leaves(16, 1);
            let weight = |(label, content): &(Vec<u8>, Vec<u8>)| label.len() + content.len();
            let lacks = TOGETHER + more - large.iter().map(weight).sum::<usize>();
            large[15].1 = version_of(large[15].1.len() + lacks);
            assert_eq!(large.iter().map(weight).sum::<usize>(), TOGETHER + more);
            let mut catchup = taking(&large, Spare::default());
            assert!(catchup.portions((HEIGHT, Path::TOP), portions(&large), &none));
            assert_eq!(kept(&catchup), entries, "{more} over");
        }
    }

    #[test]
    fn what_its_own_tree_has_stays() {
        let whole = leaves(16, 1);
        let (twigs, below) = cut(&whole, 8);
        let own = |twig: &Twig| *twig == twigs[0];
        let mut catchup = taking(&whole, Spare::default());
        assert!(catchup.portions((HEIGHT, Path::TOP), by_hash(&twigs), &own));
        let rest = whole[8..].to_vec();
        assert!(catchup.portions((HEIGHT, below[1].clone()), whole_of(rest.clone()), &none));
        let ((), haul) = catchup.finish(&own).unwrap();
        assert_eq!(
            parts(&haul),
            [Mend::Stay(vec![0], vec![7]), Mend::Are(rest)]
        );
    }

    #[test]
    fn what_it_took_for_a_state_it_gave_up_it_does_not_ask_for() {
        let mut before = leaves(16, 1);
        let (twigs, below) = cut(&before, 8);
        let mut catchup = taking(&before, Spare::default());
        assert!(catchup.portions((HEIGHT, Path::TOP), by_hash(&twigs), &none));
        for (way, run) in below.iter().zip(before.chunks(8)) {
            assert!(catchup.portions((HEIGHT, way.clone()), whole_of(run.to_vec()), &none));
        }
        let spare = catchup.into_spare();
        assert_eq!(spare.len(), 2);
        before[15].1 = wrote(2);
        let (now, there) = cut(&before, 8);
        let mut again = taking(&before, spare);
        assert!(again.portions((HEIGHT, Path::TOP), by_hash(&now), &none));
        assert_eq!(ways(&mut again), [there[1].clone()], "what changed");
        assert_eq!(again.into_spare().len(), 2, "still at hand");
    }

    /// A replica's own keys.
    struct Own(Tree);

    impl Own {
        fn of(leaves: &StateLeaves) -> Self {
            let mut tree = Tree::new();
            for (label, content) in leaves {
                let _new = tree.insert(label, Fielded::named(content).unwrap());
            }
            Self(tree)
        }
    }

    impl Owns for Own {
        fn holds(&self, twig: &Twig) -> bool {
            let held = self.0.twigs((twig.first(), twig.last()), |_, _| false);
            held.is_some_and(|held| held == [twig.clone()])
        }

        fn tips(&self, twig: &Twig) -> Vec<Digest> {
            self.0.tips(twig.first(), twig.last())
        }
    }

    /// The state with these keys, as one hands it out.
    fn larder(dir: &std::path::Path, keys: &[(u32, u8)]) -> (Larder, StateLeaves) {
        larder_of(dir, keys, 100)
    }

    /// The same, where each value is of `size` bytes.
    fn larder_of(dir: &std::path::Path, keys: &[(u32, u8)], size: usize) -> (Larder, StateLeaves) {
        let mut state = FieldedState::on(Fielded::new(dir).unwrap(), Retention::default());
        let batch = keys.iter().fold(WriteBatch::new(), |batch, (key, value)| {
            batch.put(key.to_be_bytes(), vec![*value; size])
        });
        let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
        let stock = Stock::of(&state.shelving().unwrap().write().unwrap());
        let all = stock.leaves(b"k", b"l").unwrap();
        let each: Vec<Twig> = all
            .chunks(1)
            .map(|leaf| Twig::over(leaf, Fielded::named).unwrap())
            .collect();
        (Larder::new(Twig::bundle(&each, 8), stock), all)
    }

    /// Takes all the keys that `from` has, and says how many leaves came.
    fn take(catchup: &mut Catchup<()>, from: &Larder, own: &impl Owns) -> usize {
        take_some(catchup, from, own, usize::MAX)
    }

    /// The same, until `most` answers came.
    fn take_some(catchup: &mut Catchup<()>, from: &Larder, own: &impl Owns, most: usize) -> usize {
        let mut came = Vec::new();
        let mut asks = Vec::new();
        while let Some((_, part)) = {
            asks.extend(catchup.asks(&[NodeId::new(1)], own));
            asks.pop()
        } {
            let Part::Keys(way, tips) = part else {
                panic!("it has the rest");
            };
            let portions = from.help(&way, &tips).unwrap().unwrap();
            came.extend(portions.iter().map(|portion| match portion {
                Portion::Twig(_) => 0,
                Portion::Leaves(leaves) => leaves.len(),
            }));
            assert!(catchup.portions((HEIGHT, way), portions, own));
            if came.len() >= most {
                break;
            }
        }
        came.into_iter().sum()
    }

    #[test]
    fn one_that_starts_again_goes_on_with_what_it_took() {
        const KEYS: usize = 6_000;
        let mut keys: Vec<(u32, u8)> = (0..).map(|key| (key, 1)).take(KEYS).collect();
        let [first, later, waits] = [(); 3].map(|()| tempfile::tempdir().unwrap());
        let path = waits.path().join("taking");
        let spare = || Spare::new(Spool::new(path.clone()));
        let (from, all) = larder_of(first.path(), &keys, 4_096);
        let mut before = taking(&all, spare());
        let had = take_some(&mut before, &from, &none, 100);
        assert!((3_000..5_000).contains(&had), "{had}: some");
        // It stops there, and the shard goes on.
        drop(before);
        keys[9].1 = 2;
        let (next, whole) = larder_of(later.path(), &keys, 4_096);
        let mut again = taking(&whole, spare());
        let came = take(&mut again, &next, &none);
        // What came last may not be written down yet.
        assert!(came < KEYS - 1_000, "{came} after {had}");
        let ((), haul) = again.finish(&none).unwrap();
        let taken = parts(&haul).into_iter().filter_map(|part| {
            let Mend::Are(leaves) = part else { return None };
            Some(leaves)
        });
        assert!(taken.flatten().eq(whole));
    }

    #[test]
    fn what_it_took_and_its_disk_spoilt_makes_no_state() {
        let keys: Vec<(u32, u8)> = (0..3_000).map(|key| (key, 1)).collect();
        let [dir, waits] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let path = waits.path().join("taking");
        let spare = || Spare::new(Spool::new(path.clone()));
        let (from, all) = larder_of(dir.path(), &keys, 8_192);
        let mut before = taking(&all, spare());
        assert_eq!(take(&mut before, &from, &none), keys.len());
        drop(before);
        // One byte of a value.
        let mut bytes = std::fs::read(&path).unwrap();
        let value = bytes.windows(4_096).position(|run| run == [1; 4_096]);
        bytes[value.unwrap()] = 2;
        std::fs::write(&path, bytes).unwrap();
        let mut again = taking(&all, spare());
        assert!(take(&mut again, &from, &none) < 2_500, "it had some");
        let ((), haul) = again.finish(&none).unwrap();
        assert!(haul.all().is_err());
    }

    #[test]
    fn it_takes_only_what_is_near_a_key_that_changed() {
        let [one, two, three] = [(); 3].map(|()| tempfile::tempdir().unwrap());
        let mut keys: Vec<(u32, u8)> = (0..2000).map(|key| (key * 7, 1)).collect();
        let (_, before) = larder(one.path(), &keys);
        // One in each part of the state, and one more.
        for at in (0..2000).step_by(100) {
            keys[at].1 = 2;
        }
        keys.push((20_000, 2));
        let (next, leaves) = larder(two.path(), &keys);
        let own = Own::of(&before);
        let mut catchup = taking(&leaves, Spare::default());
        let came = take(&mut catchup, &next, &own);
        assert!((21..=21 * RUN).contains(&came), "{came}");
        // It gives that up for a later one, and keeps what it took.
        keys[1050].1 = 3;
        let (later, last) = larder(three.path(), &keys);
        let mut again = taking(&last, catchup.into_spare());
        let more = take(&mut again, &later, &own);
        assert!((1..=RUN).contains(&more), "{more}");
        let ((), haul) = again.finish(&own).unwrap();
        assert_eq!(haul.keys(), Own::of(&last).0.root());
        let taken: usize = parts(&haul)
            .iter()
            .filter_map(|part| {
                if let Mend::Are(some) = part {
                    Some(some.len())
                } else {
                    None
                }
            })
            .sum();
        assert!((22..=22 * RUN).contains(&taken), "{taken}");
        // For the same state again it need not ask for any key.
        let mut same = taking(&last, Spare::default());
        assert_eq!(take(&mut same, &later, &none), last.len());
        let mut top = taking(&last, same.into_spare());
        assert_eq!(top.asks(&[NodeId::new(1)], &none).len(), 1, "the top alone");
        top.again();
        assert_eq!(take(&mut top, &later, &none), 0);
        // One without any keys takes them all.
        let mut fresh = taking(&last, Spare::default());
        assert_eq!(take(&mut fresh, &later, &none), last.len());
        assert_eq!(fresh.finish(&none).unwrap().1.keys(), haul.keys());
    }

    /// A replica's own keys, which it looks at one by one, and its height.
    struct Close(Own, StateLeaves, Cell<Height>);

    impl Owns for Close {
        fn holds(&self, twig: &Twig) -> bool {
            self.0.holds(twig)
        }

        fn tips(&self, twig: &Twig) -> Vec<Digest> {
            self.0.tips(twig)
        }

        fn near(&self, twig: &Twig) -> Option<Near> {
            let ends = twig.first()..=twig.last();
            let within = self.1.iter();
            let within = within.filter(|(label, _)| ends.contains(&label.as_slice()));
            let named =
                within.map(|(label, content)| (label.clone(), Fielded::named(content).unwrap()));
            Some(Near::of(named.collect()))
        }

        fn at(&self) -> Option<Height> {
            Some(self.2.get())
        }
    }

    #[test]
    fn between_what_it_has_and_what_came_it_need_not_look() {
        let [one, two] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let mut keys: Vec<(u32, u8)> = (0..32).map(|key| (key, 1)).collect();
        let (_, before) = larder(one.path(), &keys);
        // One in the first half of a small subtree, and one in the other.
        for changed in [9, 18] {
            keys[changed].1 = 2;
        }
        let (next, leaves) = larder(two.path(), &keys);
        let own = Close(Own::of(&before), before, Cell::new(HEIGHT));
        let is_sure = |(between, _): &&Placed| *between == Between::Nothing;
        let took = || {
            let mut catchup = taking(&leaves, Spare::default());
            assert!(take(&mut catchup, &next, &own) < 32, "not all of them");
            catchup.keys
        };
        let (_, loads) = took().loads();
        let sure: Vec<_> = loads.iter().filter(is_sure).collect();
        assert!(sure.iter().any(|(_, load)| matches!(load, Load::Own(_))));
        assert!(sure.iter().any(|(_, load)| matches!(load, Load::Taken(..))));
        // Once its ledger went on, it looks everywhere.
        let mut held = took();
        let later = HEIGHT.next().unwrap();
        own.2.set(later);
        held.settle(&own);
        let (by, unsure) = held.loads();
        assert_eq!(by, Some(later));
        assert_eq!(unsure.iter().filter(is_sure).count(), 0);
    }

    #[test]
    fn where_a_key_of_its_own_goes_it_is_to_look() {
        let one = tempfile::tempdir().unwrap();
        let keys: Vec<(u32, u8)> = (0..32).map(|key| (key, 1)).collect();
        let (_, before) = larder(one.path(), &keys);
        for gone in 0..31 {
            let two = tempfile::tempdir().unwrap();
            let rest = keys.iter().copied().filter(|(key, _)| *key != gone);
            let (next, leaves) = larder(two.path(), &rest.collect::<Vec<_>>());
            let own = Close(Own::of(&before), before.clone(), Cell::new(HEIGHT));
            let mut catchup = taking(&leaves, Spare::default());
            assert!(take(&mut catchup, &next, &own) < 31, "not all of them");
            let (_, loads) = catchup.keys.loads();
            let label = Fielded::label(&gone.to_be_bytes());
            let part = loads.iter().find(|(_, load)| match load {
                Load::Own(twig) | Load::Taken(twig, _) => twig.last() > label.as_slice(),
            });
            assert_eq!(part.unwrap().0, Between::Unsought, "{gone} goes there");
        }
    }

    /// One that is `pace` heights further each time it is looked at, and
    /// counts how often it is asked what it holds.
    struct Going {
        own: Own,
        pace: u64,
        at: Cell<u64>,
        asked: Cell<usize>,
    }

    impl Owns for Going {
        fn holds(&self, twig: &Twig) -> bool {
            self.asked.update(|times| times.saturating_add(1));
            self.own.holds(twig)
        }

        fn tips(&self, twig: &Twig) -> Vec<Digest> {
            self.own.tips(twig)
        }

        fn at(&self) -> Option<Height> {
            self.at.update(|at| at.saturating_add(self.pace));
            Some(Height::new(self.at.get()))
        }
    }

    #[test]
    fn what_it_has_it_looks_at_again_once_however_far_its_ledger_goes_on() {
        let [one, two] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let mut keys: Vec<(u32, u8)> = (0..2000).map(|key| (key * 7, 1)).collect();
        let (_, before) = larder(one.path(), &keys);
        for at in (0..2000).step_by(100) {
            keys[at].1 = 2;
        }
        let (next, leaves) = larder(two.path(), &keys);
        let [still, going] = [0, 1].map(|pace| {
            let own = Going {
                own: Own::of(&before),
                pace,
                at: Cell::new(1),
                asked: Cell::new(0),
            };
            let mut catchup = taking(&leaves, Spare::default());
            let _came = take(&mut catchup, &next, &own);
            let taking = own.asked.replace(0);
            let ((), haul) = catchup.finish(&own).unwrap();
            assert_eq!(haul.keys(), Own::of(&leaves).0.root());
            (taking, own.asked.get())
        });
        assert_eq!(still.1, 0, "it is sure of what it has");
        assert_eq!(going.0, still.0, "nor does it look while it takes");
        assert!((1..=still.0).contains(&going.1), "{going:?} {still:?}");
    }

    #[test]
    fn what_it_asked_for_by_its_hash_alone_it_does_not_take() {
        let whole = leaves(16, 1);
        let mut catchup = taking(&whole, Spare::default());
        assert_eq!(ways(&mut catchup), [Path::TOP]);
        let root = Twig::over(&whole, Fielded::named).unwrap();
        assert!(!catchup.portions((HEIGHT, Path::TOP), by_hash(&[root]), &none));
        assert!(catchup.portions((HEIGHT, Path::TOP), whole_of(whole), &none));
        assert!(ways(&mut catchup).is_empty(), "all of it");
    }

    /// Applies a block that writes the keys `writes` say, or deletes them.
    fn apply(ledger: &mut Ledger, writes: &[(u16, Option<u8>)]) {
        let batch = writes
            .iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                let key = key.to_be_bytes();
                match value {
                    Some(value) => batch.put(key, vec![*value; 40]),
                    None => batch.delete(key),
                }
            });
        // One that writes nothing is no command.
        let command = Command::Kv(batch).encode().ok();
        let orders = command.map(|command| order(&ingress(1, 0, command.payload().to_vec())));
        let block = Tick::untimed(orders.into_iter().collect());
        let _settled = ledger.apply(&block, &vouchers());
    }

    #[test]
    fn a_ledger_names_the_small_subtrees_within_a_large_one() {
        let mut ledger = Ledger::new(ShardState::default());
        let all: Vec<_> = (0..600).map(|key| (key, Some(1))).collect();
        apply(&mut ledger, &all);
        let twig = |keys: [u16; 2]| {
            let leaves = keys.map(|key| (Fielded::label(&key.to_be_bytes()), wrote(1)));
            Twig::over(&leaves[..], Fielded::named).unwrap()
        };
        assert!(ledger.tips(&twig([0, 599])).len() > 2);
        assert_eq!(ledger.tips(&twig([7, 8])), [], "it is smaller");
        assert!(ledger.near(&twig([7, 8])).is_some(), "it looks at each key");
        assert_ne!(ledger.height(), Height::ZERO);
        assert_eq!(ledger.at(), Some(ledger.height()), "it named its state");
    }

    /// Those writes, of keys below 600.
    fn writes(most: usize) -> impl Strategy<Value = Vec<(u16, Option<u8>)>> {
        let value = proptest::option::weighted(0.7, any::<u8>());
        proptest::collection::vec((0_u16..600, value), 0..most)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// A ledger that lags takes little but what differs, wherever that is
        /// and whatever goes, also if it goes on meanwhile.
        #[test]
        fn a_ledger_takes_what_differs(
            theirs in writes(12),
            own in writes(4),
            later in proptest::option::of(writes(4)),
            turn in 0_usize..6,
            in_files in any::<bool>(),
        ) {
            let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
            let base: Vec<_> = (0..600).step_by(2).map(|key| (key, Some(1))).collect();
            let [mut whole, mut behind] = dirs.each_ref().map(|dir| {
                let ledger = Ledger::new(ShardState::default()).housed(dir.path());
                let mut ledger = ledger.unwrap();
                apply(&mut ledger, &base);
                ledger
            });
            if in_files {
                behind = behind.keeping_in(KeysIn::Files(Slack::DEFAULT));
                while let Some(gathering) = behind.gathering().unwrap() {
                    behind.gathered(&gathering.write().unwrap()).unwrap();
                }
            }
            apply(&mut behind, &own);
            for writes in [&theirs[..], &[], &[], &[]] {
                apply(&mut whole, writes);
            }
            let shelved = whole.state().kv().clone().shelving().unwrap().write().unwrap();
            let stock = Stock::of(&shelved);
            let all = stock.leaves(b"k", b"l").unwrap();
            let each: Vec<Twig> = all.chunks(1)
                .map(|leaf| Twig::over(leaf, Fielded::named).unwrap()).collect();
            let larder = Larder::new(Twig::bundle(&each, 8), stock);
            let encoded = whole.encoded();
            let manifest = encoded.manifest().unwrap();
            let state = Milestone::new(whole.height(), manifest.root());
            let mut catchup = Catchup::new((), state, Spare::default());
            prop_assert!(catchup.manifest(state.height(), manifest));
            for (index, chunk) in (0..).zip(Framed::read(encoded.framed()).unwrap().chunks()) {
                prop_assert!(catchup.chunk(state.height(), index, chunk.to_vec()));
            }
            let (mut came, mut answers) = (0_usize, 0_usize);
            let mut later = later;
            let haul = loop {
                let asks = catchup.asks(&[NodeId::new(1)], &behind);
                for (_, part) in asks {
                    if answers == turn && let Some(writes) = later.take() {
                        apply(&mut behind, &writes);
                    }
                    answers = answers.saturating_add(1);
                    let Part::Keys(way, tips) = part else {
                        panic!("it has the rest");
                    };
                    let portions = larder.help(&way, &tips).unwrap().unwrap();
                    let sent = portions.iter().map(|portion| match portion {
                        Portion::Twig(_) => 0,
                        Portion::Leaves(leaves) => leaves.len(),
                    });
                    came = came.saturating_add(sent.sum());
                    let _taken = catchup.portions((state.height(), way), portions, &behind);
                }
                catchup = match catchup.finish(&behind) {
                    Ok(((), haul)) => break haul,
                    Err(catchup) => *catchup,
                };
                prop_assert!(answers < 100, "it comes to an end");
            };
            let differ = theirs.len().saturating_add(own.len());
            prop_assert!(came <= differ.saturating_mul(6).saturating_add(12), "{came}");
            let _kept = behind.leap(state, &haul).unwrap();
            prop_assert_eq!(behind.state().kv(), whole.state().kv());
            prop_assert_eq!(behind.attested(), behind.afresh());
            prop_assert_eq!(behind.encoded().keys(), encoded.keys());
        }
    }
}
