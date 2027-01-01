//! What a member took of states that it gave up for a newer one, or had taken
//! when it stopped: most of the next state is the same.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_storage::StateLeaves;

use crate::checkpoint::{ChunkHash, Manifest};
use crate::replica::{Spool, Spooled, Waited};

/// A chunk that it took.
pub(super) type Chunk = Spooled<Vec<u8>>;

/// How many leaves it tells apart together at most, of what it took for another
/// state: few, so that it need not ask for much that it has when a state
/// changed a little.
pub(super) const RUN: usize = 16;

/// How many bytes of subtrees it looks into at most to tell what it has of one
/// that it asks for: of a larger one, what makes it is asked for first.
const LOOKS: usize = 4 << 20;

/// Whether a subtree may hold smaller ones that are to be told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grain {
    Coarse,
    /// It has [`RUN`] leaves at most.
    Fine,
}

/// The leaves of a subtree.
#[derive(Debug)]
struct Held {
    twig: Twig,
    leaves: Spooled,
    grain: Grain,
}

/// Subtrees that it took, by their first keys, none of which share any,
/// chunks, by their names, and where more are to wait.
#[derive(Debug, Default)]
pub(crate) struct Spare {
    chunks: BTreeMap<ChunkHash, Chunk>,
    held: BTreeMap<Vec<u8>, Held>,
    spool: Spool,
}

impl Spare {
    /// What `spool` held when the member stopped, for more to wait there.
    pub(crate) fn new(mut spool: Spool) -> Self {
        let waited = spool.waited();
        let mut spare = Self {
            spool,
            ..Self::default()
        };
        for part in waited {
            match part {
                Waited::Keys(twig, leaves) => spare.put(twig, leaves),
                Waited::Chunk(hash, chunk) => drop(spare.chunks.insert(hash, chunk)),
            }
        }
        spare
    }

    /// Has the `leaves` of `twig`, which came, wait with the others.
    pub(super) fn wait(&mut self, twig: &Twig, leaves: StateLeaves) -> Spooled {
        self.spool.leaves(twig, leaves)
    }

    /// Has the chunk `bytes` of the name `name`, which came, wait likewise.
    pub(super) fn wait_chunk(&mut self, name: ChunkHash, bytes: Vec<u8>) -> Chunk {
        self.spool.chunk(name, bytes)
    }

    /// The leaves of `parts`, side by side, which make `twig`, as one.
    pub(super) fn join(&mut self, twig: &Twig, parts: &[&Spooled]) -> Option<Spooled> {
        self.spool.join(twig, parts)
    }

    /// Has the `leaves` of `twig` too: what shares some of its keys is of an
    /// older state.
    pub(super) fn put(&mut self, twig: Twig, leaves: Spooled) {
        self.insert(Held {
            twig,
            leaves,
            grain: Grain::Coarse,
        });
    }

    fn insert(&mut self, held: Held) {
        let older: Vec<Vec<u8>> = self.firsts(&held.twig).collect();
        for first in older {
            let _older = self.held.remove(&first);
        }
        let _none = self.held.insert(held.twig.first().to_vec(), held);
    }

    /// The first key of each that shares some with `twig`, in order.
    fn firsts(&self, twig: &Twig) -> impl Iterator<Item = Vec<u8>> + use<'_> {
        let before = (Bound::Unbounded, Bound::Excluded(twig.first()));
        let before = self.held.range::<[u8], _>(before).next_back();
        let reaches = before.filter(|(_, held)| held.twig.last() >= twig.first());
        let reaches = reaches.map(|(first, _)| first.clone());
        let within: Vec<_> = self
            .within(twig)
            .map(|held| held.first().to_vec())
            .collect();
        reaches.into_iter().chain(within)
    }

    /// What it has that starts where `twig` lies, in order.
    fn within(&self, twig: &Twig) -> impl Iterator<Item = &Twig> + use<'_> {
        let ends = (Bound::Included(twig.first()), Bound::Included(twig.last()));
        let held = self.held.range::<[u8], _>(ends);
        held.map(|(_, held)| &held.twig)
    }

    /// Hands over what makes the subtree `twig`, side by side, if it has all
    /// of it.
    pub(super) fn take(&mut self, twig: &Twig) -> Option<Vec<(Twig, Spooled)>> {
        let held: Vec<Twig> = self.within(twig).cloned().collect();
        if Twig::root(&held) != Some(twig.hash()) {
            return None;
        }
        let taken = held.iter().map(|held| self.held.remove(held.first()));
        let taken = taken.map(|one| one.map(|one| (one.twig, one.leaves)));
        taken.collect()
    }

    /// The hashes of the small subtrees that it has where `twig` lies, which
    /// it lacks as it is.
    pub(super) fn tips(&mut self, twig: &Twig) -> Vec<Digest> {
        self.look(twig);
        self.within(twig).map(Twig::hash).collect()
    }

    /// Tells the small subtrees apart where `twig` lies, unless that is much to
    /// read.
    fn look(&mut self, twig: &Twig) {
        let firsts: Vec<Vec<u8>> = self.firsts(twig).collect();
        let is_coarse = |held: &&Held| held.grain == Grain::Coarse;
        let coarse = || {
            firsts
                .iter()
                .filter_map(|first| self.held.get(first))
                .filter(is_coarse)
        };
        let sizes = coarse().map(|held| held.leaves.weigh());
        if sizes.fold(0, usize::saturating_add) > LOOKS {
            return;
        }
        let coarse: Vec<Vec<u8>> = coarse().map(|held| held.twig.first().to_vec()).collect();
        for first in coarse {
            let held = self.held.remove(&first);
            // What cannot be read it lacks.
            let runs = held.and_then(|held| held.leaves.runs(RUN).ok());
            for (run, leaves) in runs.into_iter().flatten() {
                let at = run.first().to_vec();
                let fine = Held {
                    twig: run,
                    leaves,
                    grain: Grain::Fine,
                };
                let _none = self.held.insert(at, fine);
            }
        }
    }

    /// Has the `chunks` too.
    pub(super) fn add(&mut self, chunks: impl Iterator<Item = (ChunkHash, Chunk)>) {
        self.chunks.extend(chunks);
    }

    /// The chunks that it took before which are of the state of `manifest`, by
    /// index: the others go.
    pub(super) fn chunks(&mut self, manifest: &Manifest) -> BTreeMap<u32, Chunk> {
        let mut chunks = std::mem::take(&mut self.chunks);
        let names = (0_u32..).zip(manifest.names());
        names
            .filter_map(|(index, name)| Some((index, chunks.remove(&name)?)))
            .collect()
    }

    /// How many subtrees it has.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::merkle::Twig;
    use oleaph_storage::{Fielded, StateLeaves};

    use super::{LOOKS, RUN, Spare};

    /// As many keys as `count`, each with `len` bytes, and the subtree of them.
    fn held(count: u8, len: usize) -> (Twig, StateLeaves) {
        let leaves = (0..count).map(|key| {
            let value = u32::try_from(len).unwrap().to_le_bytes();
            let head = [1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1];
            (vec![key], [&head[..], &value, &vec![7; len]].concat())
        });
        let leaves: StateLeaves = leaves.collect();
        (Twig::over(&leaves, Fielded::named).unwrap(), leaves)
    }

    #[test]
    fn it_tells_the_small_subtrees_apart_unless_that_is_much_to_read() {
        // One of 17 bytes beside the value, and a label.
        let each = LOOKS.div_euclid(64) - 18;
        let small = 64_usize.div_euclid(RUN);
        for (len, apart) in [(10, small), (each, small), (each + 1, 1)] {
            let (twig, leaves) = held(64, len);
            let mut spare = Spare::default();
            let waits = spare.wait(&twig, leaves);
            spare.put(twig.clone(), waits);
            for _ in 0..2 {
                assert_eq!(spare.tips(&twig).len(), apart, "{len}");
            }
            let taken = spare.take(&twig).unwrap();
            assert_eq!(taken.len(), apart, "it has all of it still");
        }
    }
}
