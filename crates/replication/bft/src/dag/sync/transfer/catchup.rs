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
//! it. A subtree that its own tree holds just so it does not ask for. This
//! is how Merkle trees are reconciled since Demers et al. (PODC 1987), and
//! how Ethereum's nodes heal their state.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::{Digest, Path, Twig};
use oleaph_storage::{Fielded, StateLeaves};

use crate::checkpoint::{ChunkHash, Framed, Height, Manifest, Milestone, Part};
use crate::replica::{Haul, Load, Spool, Spooled};

/// How many parts it asks for at once.
const WINDOW: usize = 8;

/// Leaves of trees that it took, by the hashes of the trees, and where more
/// are to wait.
#[derive(Debug, Default)]
pub(crate) struct Spare {
    held: BTreeMap<Digest, Spooled>,
    spool: Spool,
}

impl Spare {
    /// None yet, to wait in `spool`.
    pub(crate) const fn new(spool: Spool) -> Self {
        Self {
            held: BTreeMap::new(),
            spool,
        }
    }
}

/// A subtree of the tree over the keys, found.
#[derive(Debug)]
enum Found {
    /// The replica's own tree has it.
    Own(Twig),
    /// It took it.
    Taken(Digest, Spooled),
}

/// The keys of the state, as far as the replica took them in.
#[derive(Debug, Default)]
struct Keys {
    /// The subtrees to ask for, by the way to each, with their hashes.
    wanted: BTreeMap<Path, Digest>,
    /// Those it has, likewise: in the order of their keys.
    found: BTreeMap<Path, Found>,
    /// Leaves it took for a state it gave up for this one.
    spare: Spare,
}

impl Keys {
    /// Has the subtree of hash `hash` at `way` as what it took before, or
    /// wants it.
    fn want(&mut self, way: Path, hash: Digest) {
        match self.spare.held.remove(&hash) {
            Some(leaves) => drop(self.found.insert(way, Found::Taken(hash, leaves))),
            None => drop(self.wanted.insert(way, hash)),
        }
    }

    /// The ways to the subtrees to ask for.
    fn lacking(&self) -> impl Iterator<Item = Path> + '_ {
        self.wanted.keys().cloned()
    }

    /// Takes in `twigs`, if they make the one wanted at `way`, of which
    /// `own` says which the replica's own tree has. Says whether they do.
    fn twigs(&mut self, way: &Path, twigs: Vec<Twig>, own: impl Fn(&Twig) -> bool) -> bool {
        let wanted = self.wanted.get(way).copied();
        let made = Twig::unfold(&twigs).filter(|(hash, _)| wanted == Some(*hash));
        let Some((_, ways)) = made else {
            return false;
        };
        let _found = self.wanted.remove(way);
        for (twig, below) in twigs.into_iter().zip(&ways) {
            let way = way.then(below);
            if own(&twig) {
                let _new = self.found.insert(way, Found::Own(twig));
            } else {
                self.want(way, twig.hash());
            }
        }
        true
    }

    /// Takes in `leaves`, if they are those of the subtree wanted at
    /// `way`. Says whether they are.
    fn leaves(&mut self, way: &Path, leaves: StateLeaves) -> bool {
        let wanted = self.wanted.get(way).copied();
        let made = Twig::over(&leaves, Fielded::named).filter(|twig| wanted == Some(twig.hash()));
        let Some(twig) = made else {
            return false;
        };
        let _found = self.wanted.remove(way);
        let taken = Found::Taken(twig.hash(), self.spare.spool.keep(leaves));
        let _new = self.found.insert(way.clone(), taken);
        true
    }

    /// Wants each that its own tree had and, as `own` says, has no more:
    /// it went on meanwhile.
    fn check(&mut self, own: impl Fn(&Twig) -> bool) {
        let gone = self.found.iter().filter_map(|(way, found)| match found {
            Found::Own(twig) if !own(twig) => Some((way.clone(), twig.hash())),
            Found::Own(_) | Found::Taken(..) => None,
        });
        for (way, hash) in gone.collect::<Vec<_>>() {
            let _stale = self.found.remove(&way);
            self.want(way, hash);
        }
    }

    /// What makes the replica's own keys these.
    fn loads(self) -> Vec<Load> {
        let loads = self.found.into_values().map(|found| match found {
            Found::Own(twig) => Load::Own(twig),
            Found::Taken(_, leaves) => Load::Taken(leaves),
        });
        loads.collect()
    }

    /// What it took.
    fn into_spare(mut self) -> Spare {
        let taken = self.found.into_values().filter_map(|found| match found {
            Found::Taken(hash, leaves) => Some((hash, leaves)),
            Found::Own(_) => None,
        });
        self.spare.held.extend(taken);
        self.spare
    }
}

/// The state at a certified checkpoint, as far as the replica took it
/// in, with the committee's word for it, `C`.
#[derive(Debug)]
pub(crate) struct Catchup<C> {
    certificate: C,
    /// The state the committee's word names.
    state: Milestone,
    manifest: Option<Manifest>,
    chunks: BTreeMap<u32, Vec<u8>>,
    keys: Keys,
    /// The parts asked for and not yet taken in.
    asked: BTreeSet<Part>,
    /// How many asks it sent, to ask each member in turn.
    turn: usize,
}

impl<C> Catchup<C> {
    /// Starts taking `state`, which `certificate` certifies, with what it
    /// took of the keys of others, `spare`.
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
            turn: 0,
        }
    }

    /// What it took of the keys, for another state.
    pub(crate) fn into_spare(self) -> Spare {
        self.keys.into_spare()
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

    /// Forgets what it asked for, so that it asks again: the answers may
    /// have been lost.
    pub(crate) fn again(&mut self) {
        self.asked.clear();
    }

    /// The parts it lacks, in the order it asks for them.
    fn parts(&self) -> impl Iterator<Item = Part> + '_ {
        let first = self.manifest.is_none().then_some(Part::Manifest);
        let chunks = self.lacking().map(|(index, _)| Part::Chunk(index));
        let keys = self.keys.lacking().map(Part::Keys);
        first.into_iter().chain(chunks).chain(keys)
    }

    /// The parts to ask `members` for next, each in turn.
    pub(crate) fn asks(&mut self, members: &[NodeId]) -> Vec<(NodeId, Part)> {
        let room = WINDOW.saturating_sub(self.asked.len());
        let parts: Vec<Part> = self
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
            let _asked = self.asked.remove(&Part::Manifest);
            // A tree of no keys has no subtree to ask for.
            if Twig::root(&[]) != Some(manifest.keys()) {
                self.keys.want(Path::TOP, manifest.keys());
            }
            self.manifest = Some(manifest);
        }
        named
    }

    /// The chunks it still lacks, by index, with their hashes, once it has
    /// the manifest.
    pub(crate) fn lacking(&self) -> impl Iterator<Item = (u32, ChunkHash)> + '_ {
        self.manifest
            .iter()
            .flat_map(|manifest| (0_u32..).zip(manifest.chunks().iter().copied()))
            .filter(|(index, _)| !self.chunks.contains_key(index))
    }

    /// Takes in `bytes`, if they are chunk `index` of the state at
    /// `height`, and says whether they were.
    pub(crate) fn chunk(&mut self, height: Height, index: u32, bytes: Vec<u8>) -> bool {
        let named = height == self.height()
            && self
                .manifest
                .as_ref()
                .is_some_and(|manifest| manifest.holds(index, &bytes));
        if named {
            let _asked = self.asked.remove(&Part::Chunk(index));
            drop(self.chunks.insert(index, bytes));
        }
        named
    }

    /// Takes in `twigs`, if they make the subtree `way` leads to over the
    /// keys of the state at `height`, and says whether they did. Those its
    /// own tree has, `own` says.
    pub(crate) fn twigs(
        &mut self,
        (height, way): (Height, Path),
        twigs: Vec<Twig>,
        own: impl Fn(&Twig) -> bool,
    ) -> bool {
        let named = height == self.height() && self.keys.twigs(&way, twigs, own);
        if named {
            let _asked = self.asked.remove(&Part::Keys(way));
        }
        named
    }

    /// Takes in `leaves`, if they are those of the subtree `way` leads to
    /// over the keys of the state at `height`, and says whether they were.
    pub(crate) fn leaves(&mut self, (height, way): (Height, Path), leaves: StateLeaves) -> bool {
        let named = height == self.height() && self.keys.leaves(&way, leaves);
        if named {
            let _asked = self.asked.remove(&Part::Keys(way));
        }
        named
    }

    /// The certificate and the state it certifies, once every part is in,
    /// and its own tree has what it had, as `own` says; or else itself.
    pub(crate) fn finish(mut self, own: impl Fn(&Twig) -> bool) -> Result<(C, Haul), Box<Self>> {
        if self.parts().next().is_some() {
            return Err(Box::new(self));
        }
        self.keys.check(own);
        if self.parts().next().is_some() {
            return Err(Box::new(self));
        }
        let keys = self.manifest.as_ref().map(Manifest::keys);
        let chunks: Vec<Vec<u8>> = self.chunks.values().cloned().collect();
        // A manifest counts its chunks in a u32, so they always frame.
        match (Framed::frame(&chunks), keys) {
            (Ok(framed), Some(keys)) => {
                Ok((self.certificate, Haul::new(framed, keys, self.keys.loads())))
            }
            (Err(_), _) | (_, None) => {
                let spare = self.keys.into_spare();
                Err(Box::new(Self::new(self.certificate, self.state, spare)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::{Path, Twig};
    use oleaph_storage::{Fielded, Mend, StateLeaves};

    use super::{Catchup, Spare, WINDOW};
    use crate::checkpoint::{Framed, Height, Manifest, Milestone, Part};
    use crate::replica::Haul;

    /// The manifest of `chunks`.
    fn manifest(chunks: &[Vec<u8>]) -> Manifest {
        Manifest::over(chunks.iter().map(Vec::as_slice), Twig::root(&[]).unwrap())
    }

    /// A state of thirteen chunks, and the committee's word for it.
    fn state() -> (Vec<Vec<u8>>, (&'static str, Milestone)) {
        let bytes: Vec<Vec<u8>> = (0_u8..13).map(|chunk| vec![chunk; 100]).collect();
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
        let first = catchup.asks(&members);
        assert_eq!(wanted(&first), vec![Part::Manifest], "the manifest first");
        assert!(catchup.asks(&members).is_empty(), "asked once");
        catchup.again();
        assert_eq!(
            wanted(&catchup.asks(&members)),
            vec![Part::Manifest],
            "again"
        );

        let other = Manifest::over([b"another state".as_slice()], manifest.keys());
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

        let asks = catchup.asks(&members);
        let parts = wanted(&asks);
        assert_eq!(parts.len(), WINDOW, "a window of chunks");
        let askees: Vec<NodeId> = asks.iter().map(|(to, _)| *to).collect();
        assert!(
            members.iter().all(|member| askees.contains(member)),
            "each in turn"
        );
        assert!(catchup.asks(&members).is_empty(), "the window is full");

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
            let more = catchup.asks(&members);
            assert!(
                wanted(&more)
                    .iter()
                    .all(|part| matches!(part, Part::Chunk(at) if *at > index)),
                "only missing ones"
            );
        }
        let (certified, haul) = catchup.finish(|_| false).unwrap();
        assert_eq!(certified, "certified", "the certificate");
        assert_eq!(haul.framed(), Framed::frame(&chunks).unwrap(), "the state");
        assert_eq!(haul.parts().count(), 0, "no keys");
    }

    #[test]
    fn it_finishes_only_with_every_chunk() {
        let (chunks, (certificate, named)) = state();
        let catchup = Catchup::new(certificate, named, Spare::default());
        let Err(mut catchup) = catchup.finish(|_| false) else {
            panic!("no manifest yet");
        };
        assert!(catchup.manifest(Height::new(9), manifest(&chunks)), "taken");
        assert!(catchup.chunk(Height::new(9), 0, chunks[0].clone()), "one");
        assert!(catchup.finish(|_| false).is_err(), "one chunk is not all");
    }

    /// The parts of `haul`, all of which can be read.
    fn parts(haul: &Haul) -> Vec<Mend> {
        haul.parts().map(Result::unwrap).collect()
    }

    const HEIGHT: Height = Height::new(9);

    /// The versions of a key that version `at` alone wrote, encoded.
    fn wrote(at: u8) -> Vec<u8> {
        [&[1, 0, 0, 0, at, 0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 4]].concat()
    }

    /// `count` keys that version `content` wrote.
    fn leaves(count: u8, content: u8) -> StateLeaves {
        (0..count).map(|key| (vec![key], wrote(content))).collect()
    }

    /// Starts taking the state of the keys `leaves`, and takes in all of
    /// it but those.
    fn taking(leaves: &StateLeaves, spare: Spare) -> Catchup<()> {
        let keys = Twig::over(leaves, Fielded::named).unwrap().hash();
        let manifest = Manifest::over([b"head".as_slice()], keys);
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
        let asks = catchup.asks(&[NodeId::new(1)]);
        let ways = asks.into_iter().map(|(_, part)| match part {
            Part::Keys(way) => way,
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
        assert!(!catchup.twigs(top(), others, |_| false), "others");
        assert!(!catchup.twigs(top(), Vec::new(), |_| false), "none");
        let elsewhere = (Height::new(8), Path::TOP);
        assert!(
            !catchup.twigs(elsewhere, twigs.clone(), |_| false),
            "height"
        );
        assert!(ways(&mut catchup).is_empty(), "still asked for");
        // The second its own tree has.
        let own = |twig: &Twig| *twig == twigs[1];
        assert!(catchup.twigs(top(), twigs.clone(), own));
        assert!(!catchup.twigs(top(), twigs.clone(), own), "once");
        let rest = [0, 2, 3].map(|at| below[at].clone());
        assert_eq!(ways(&mut catchup), rest, "those it lacks");
        let run = |at: usize| whole[at * 4..][..4].to_vec();
        assert!(!catchup.leaves((HEIGHT, rest[0].clone()), run(2)), "others");
        assert!(
            !catchup.leaves((HEIGHT, rest[0].clone()), Vec::new()),
            "none"
        );
        let before = (Height::new(8), rest[0].clone());
        assert!(!catchup.leaves(before, run(0)), "height");
        // In any order.
        for at in [3, 0] {
            assert!(catchup.leaves((HEIGHT, below[at].clone()), run(at)));
        }
        let mut catchup = *catchup.finish(own).unwrap_err();
        assert!(catchup.leaves((HEIGHT, below[2].clone()), run(2)));
        // Its own tree went on meanwhile.
        let mut catchup = *catchup.finish(|_| false).unwrap_err();
        assert_eq!(ways(&mut catchup), [below[1].clone()], "it lacks it now");
        assert!(catchup.leaves((HEIGHT, below[1].clone()), run(1)));
        let ((), haul) = catchup.finish(|_| false).unwrap();
        let all: Vec<_> = (0..4).map(|at| Mend::Are(run(at))).collect();
        assert_eq!(parts(&haul), all, "in the order of the keys");
        assert_eq!(
            haul.keys(),
            Twig::over(&whole, Fielded::named).unwrap().hash()
        );
    }

    #[test]
    fn what_its_own_tree_has_stays() {
        let whole = leaves(16, 1);
        let (twigs, below) = cut(&whole, 8);
        let own = |twig: &Twig| *twig == twigs[0];
        let mut catchup = taking(&whole, Spare::default());
        assert!(catchup.twigs((HEIGHT, Path::TOP), twigs.clone(), own));
        let rest = whole[8..].to_vec();
        assert!(catchup.leaves((HEIGHT, below[1].clone()), rest.clone()));
        let ((), haul) = catchup.finish(own).unwrap();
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
        assert!(catchup.twigs((HEIGHT, Path::TOP), twigs, |_| false));
        for (way, run) in below.iter().zip(before.chunks(8)) {
            assert!(catchup.leaves((HEIGHT, way.clone()), run.to_vec()));
        }
        let spare = catchup.into_spare();
        assert_eq!(spare.held.len(), 2);
        before[15].1 = wrote(2);
        let (now, there) = cut(&before, 8);
        let mut again = taking(&before, spare);
        assert!(again.twigs((HEIGHT, Path::TOP), now, |_| false));
        assert_eq!(ways(&mut again), [there[1].clone()], "what changed");
        assert_eq!(again.into_spare().held.len(), 2, "still at hand");
    }
}
