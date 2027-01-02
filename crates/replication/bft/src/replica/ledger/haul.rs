//! A state taken from the others, which may be larger than a member's
//! memory: the keys it took wait in a file until all of it is there.

use std::collections::BTreeSet;
use std::io;
use std::mem;

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::{Digest, Twig};
#[cfg(test)]
use oleaph_graph::Roots;
use oleaph_graph::{Listed, Renewal, Unrenewed};
#[cfg(test)]
use oleaph_shard::FieldedShard;
use oleaph_storage::{
    Fielded, Footprint, Gathered, Gathering, Keys as _, Mend, Mending, PagedError, Sowing,
    Sows as _, StateLeaves, Version,
};

use crate::checkpoint::{Framed, Manifest};
use crate::rejection::Fault;
use crate::replica::certified::{Between, Near, StateTree, Touched};
use crate::replica::states::Grown;
#[cfg(test)]
use crate::replica::states::leaves;
use crate::view::Height;

pub(crate) use self::course::Course;
use self::spool::Waits as _;
pub(crate) use self::spool::{Spool, Spooled, Waited};

mod course;
mod spool;

/// About how many bytes a key in memory takes beside what
/// [`Footprint`] counts: its leaf in the tree, a
/// part of the branches above that, and what is left free around both.
const BESIDE_KEY: u64 = 128;

/// About how many bytes `waiting` keys that are in memory, `changed`, take
/// there, with what the tree has of each. The rest of what a ledger holds,
/// which writing keys into files makes no less, does not count.
pub(crate) fn in_memory(changed: Footprint, waiting: usize) -> u64 {
    let waiting = u64::try_from(waiting).unwrap_or(u64::MAX);
    let beside = waiting.saturating_mul(BESIDE_KEY);
    changed.bytes().saturating_add(beside)
}

/// The keys that a member which takes a state has already.
pub(crate) trait Owns {
    /// Whether it has just the keys of the subtree `twig` where that lies.
    fn holds(&self, twig: &Twig) -> bool;

    /// The hashes of small subtrees that it has where `twig` lies.
    fn tips(&self, twig: &Twig) -> Vec<Digest>;

    /// Each key it has where `twig` lies, if they are few.
    fn near(&self, _twig: &Twig) -> Option<Near> {
        None
    }

    /// The height it has them as of, unless it may not know what changed
    /// since it last looked: what it said at one height is so for as long as
    /// it is at that.
    fn at(&self) -> Option<Height> {
        None
    }
}

/// One that has the subtrees it says, and names none.
#[cfg(test)]
impl<F: Fn(&Twig) -> bool> Owns for F {
    fn holds(&self, twig: &Twig) -> bool {
        self(twig)
    }

    fn tips(&self, _: &Twig) -> Vec<Digest> {
        Vec::new()
    }
}

/// How many of the subtrees that its tree keeps apart a ledger looks into at
/// most: a part of a state that is asked for by itself has fewer.
const FEW: usize = 128;

/// Of the subtrees that its tree keeps apart, as it was when it last named its
/// state.
impl Owns for super::Ledger {
    fn holds(&self, twig: &Twig) -> bool {
        self.tree.holds(twig) || {
            // It may be within one of those the tree keeps apart.
            let is_within = self.tips(twig).is_empty();
            let near = is_within.then(|| self.near(twig)).flatten();
            near.is_some_and(|near| near.holds(twig))
        }
    }

    fn tips(&self, twig: &Twig) -> Vec<Digest> {
        self.tree.tips(twig.first(), twig.last())
    }

    fn near(&self, twig: &Twig) -> Option<Near> {
        if self.tips(twig).get(FEW).is_some() {
            return None;
        }
        let leaves = self.state.kv().digests(twig.first(), twig.last());
        // One that cannot be read it does not have.
        leaves.ok().map(Near::of)
    }

    fn at(&self) -> Option<Height> {
        (self.touched == Touched::default()).then_some(self.height)
    }
}

/// Some keys of a state taken from the others.
#[derive(Debug, Clone)]
pub(crate) enum Load {
    /// Those of this subtree, which the member's own tree has.
    Own(Twig),
    /// These, which it took: they make this subtree.
    Taken(Twig, Spooled),
}

/// A [`Load`], with whether anything goes between it and the one before, for
/// one that has the keys it had.
pub(crate) type Placed = (Between, Load);

impl Load {
    /// The leaves `leaves`, to wait in `spool`: `None` when they are none.
    pub(crate) fn taken(leaves: StateLeaves, spool: &mut Spool) -> Option<Self> {
        let twig = Twig::over(&leaves, Fielded::named)?;
        let leaves = spool.leaves(&twig, leaves);
        Some(Self::Taken(twig, leaves))
    }

    /// The subtree of the keys.
    const fn twig(&self) -> &Twig {
        match self {
            Self::Own(twig) | Self::Taken(twig, _) => twig,
        }
    }

    /// About how many bytes it is to read.
    fn weight(&self) -> usize {
        match self {
            Self::Own(_) => 0,
            Self::Taken(_, leaves) => leaves.weigh(),
        }
    }

    /// What makes the keys of the one that takes them these, where it has just
    /// those of a subtree that `holds` says.
    ///
    /// # Errors
    ///
    /// When it does not have its own, or they cannot be read.
    fn part(&self, holds: impl Fn(&Twig) -> bool) -> io::Result<Mend> {
        match self {
            Self::Own(twig) if holds(twig) => {
                let (first, last) = (twig.first().to_vec(), twig.last().to_vec());
                Ok(Mend::Stay(first, last))
            }
            Self::Own(_) => Err(Haul::another()),
            Self::Taken(_, leaves) => leaves.read().map(Mend::Are),
        }
    }
}

/// A chunk of a graph's pages, and what it is to hold.
pub(crate) type Paged = (Listed, Spooled<Vec<u8>>);

/// A state taken from the others: what its manifest names, of which it
/// has only the keys that the one that takes it does not hold.
#[derive(Debug, Clone)]
pub(crate) struct Haul {
    /// All but the keys and the graph, framed.
    framed: Vec<u8>,
    /// Each chunk of the graph's pages, in order.
    pages: Vec<Paged>,
    /// The root of the tree over the keys.
    keys: Digest,
    /// The keys, in their order.
    loads: Vec<Placed>,
    /// The height of the one that takes it when that had what these say it
    /// has.
    by: Option<Height>,
}

impl Haul {
    /// How many bytes of the keys it took change those of a member at once.
    const BULK: usize = 1 << 20;

    /// All that `state` holds, with the chunks `framed` holds.
    #[cfg(test)]
    pub(super) fn of(state: &FieldedShard, framed: Vec<u8>) -> Self {
        let graph = state.graph();
        let pages = Roots::of(graph).chunks(graph).into_iter().map(|listed| {
            let chunk = graph.chunk_from(listed.from()).unwrap();
            (listed, Spooled::Here(chunk))
        });
        let leaves = leaves(state);
        let keys = Twig::over(&leaves, Fielded::named).map(|twig| twig.hash());
        let keys = keys.unwrap_or_else(|| Twig::root(&[]).unwrap());
        let all = Load::taken(leaves, &mut Spool::default());
        Self::new((framed, pages.collect()), keys, all.into_iter().collect())
    }

    /// The state of the chunks `framed` holds, of `pages`, those of its graph,
    /// and of `loads`, the keys whose tree has the root `keys`.
    pub(crate) fn new(
        (framed, pages): (Vec<u8>, Vec<Paged>),
        keys: Digest,
        loads: Vec<Load>,
    ) -> Self {
        let loads = loads.into_iter().map(|load| (Between::Unsought, load));
        Self::placed((framed, pages, keys), None, loads.collect())
    }

    /// The same, of `loads` that say what one that takes it has at the height
    /// `by`.
    pub(crate) fn placed(
        (framed, pages, keys): (Vec<u8>, Vec<Paged>, Digest),
        by: Option<Height>,
        loads: Vec<Placed>,
    ) -> Self {
        Self {
            framed,
            pages,
            keys,
            loads,
            by,
        }
    }

    /// All but the keys and the graph, framed.
    pub(crate) fn framed(&self) -> &[u8] {
        &self.framed
    }

    /// Its graph, made as `begin` begins, from what its chunks are to hold: what
    /// is the same stays shared with the graph that begins from.
    ///
    /// # Errors
    ///
    /// When a chunk cannot be read, or they make no graph.
    pub(crate) fn graph(
        &self,
        begin: impl FnOnce(Vec<Listed>) -> Result<Renewal, Unrenewed>,
    ) -> io::Result<Grown> {
        let mut renewal = begin(self.listed().collect()).map_err(io::Error::other)?;
        let missing: BTreeSet<_> = renewal.missing().collect();
        for (listed, chunk) in &self.pages {
            if missing.contains(&listed.from()) {
                let _mark = renewal.put(&chunk.read()?).map_err(io::Error::other)?;
            }
        }
        renewal.finish().map_err(io::Error::other)
    }

    /// What each chunk of its graph's pages is to hold, in order.
    fn listed(&self) -> impl Iterator<Item = Listed> {
        self.pages.iter().map(|(listed, _)| *listed)
    }

    /// The same, of the keys `loads`.
    #[cfg(test)]
    pub(crate) fn with(&self, loads: Vec<Load>) -> Self {
        let all_but_keys = (self.framed.clone(), self.pages.clone());
        Self::new(all_but_keys, self.keys, loads)
    }

    /// The root of the tree over the keys.
    #[cfg(test)]
    pub(crate) const fn keys(&self) -> Digest {
        self.keys
    }

    /// The keys, in their order.
    #[cfg(test)]
    pub(crate) fn loads(&self) -> Vec<Load> {
        let loads = self.loads.iter();
        loads.map(|(_, load)| load.clone()).collect()
    }

    /// What makes the keys of one that has its own these.
    #[cfg(test)]
    pub(crate) fn parts(&self) -> impl Iterator<Item = io::Result<Mend>> + '_ {
        self.loads.iter().map(|(_, load)| load.part(|_| true))
    }

    /// The keys, as one without any takes them: as [`Self::given`].
    #[cfg(test)]
    pub(crate) fn all(&self) -> io::Result<Fielded> {
        let own = super::Ledger::new(oleaph_shard::ShardState::default());
        let given = self.given(Fielded::default(), (&own.tree, &own), |_, _| false);
        Ok(given?.0)
    }

    /// `keys`, those of `own`, which takes it, made its own, and the tree over
    /// them: `before` is that over what `own` has.
    ///
    /// They are written into files on the way, some at a time, whenever
    /// `is_due` says so: all of them may be more than its memory.
    ///
    /// # Errors
    ///
    /// When they are not the keys of the state, or one cannot be read or
    /// written.
    pub(crate) fn given(
        &self,
        keys: Fielded,
        (before, own): (&StateTree, &(impl Owns + Sync)),
        is_due: impl Fn(Footprint, usize) -> bool,
    ) -> io::Result<(Fielded, StateTree)> {
        if let Some(sowing) = self.sowing(&keys, &is_due)? {
            return self.sown(keys, before.clone(), &sowing);
        }
        let is_due = |mending: &Mending| is_due(mending.changed(), mending.waiting());
        let mut mending = Mending::new(keys, Version::new(u64::MAX));
        let mut tree = before.clone();
        let taking = Taking {
            before,
            unsure: (self.by.is_none() || self.by != own.at()).then_some(own),
        };
        let mut stretches = self.stretches();
        let mut relief = Relief::default();
        while let Some(first) = stretches.next() {
            // Each after the first starts where the one before ends.
            let others = oleaph_hands::most().get().saturating_sub(1);
            let rest = stretches.by_ref().take(others);
            let rest = rest.filter_map(|next| Some((next.prior?.last().to_vec(), next)));
            let rest = rest.collect();
            let (took, written) = oleaph_hands::both(
                || mending.split(first, rest, |lane, stretch| taking.take(lane, &stretch)),
                || mem::take(&mut relief).write(),
            );
            took.map_err(|Untaken(error)| error)?;
            relief = written.map_err(Fault::from)?;
            let next = relief.next((&mut mending, &mut tree), is_due);
            relief = next.map_err(Fault::from)?;
        }
        let last = relief.write().map_err(Fault::from)?;
        last.settle(&mut mending, &mut tree).map_err(Fault::from)?;
        mending.end().map_err(Fault::from)?;
        tree.write(&mending.written(), mending.fields())
            .map_err(Fault::from)?;
        self.check(&tree)?;
        Ok((mending.finish(), tree))
    }

    /// What writes all its keys into files in place of `keys`, those of the one
    /// that takes it, if most are to be others, and so many that they are not
    /// to wait in memory, as `is_due` says: what is written anew whole goes
    /// through no memory, and each thread has its own to write.
    ///
    /// # Errors
    ///
    /// When `keys` cannot be read.
    fn sowing(
        &self,
        keys: &Fielded,
        is_due: impl Fn(Footprint, usize) -> bool,
    ) -> io::Result<Option<Sowing>> {
        let taken: usize = self.loads.iter().map(|(_, load)| load.weight()).sum();
        let taken = u64::try_from(taken).map_err(io::Error::other)?;
        let held = keys.footprint(Version::new(u64::MAX));
        let held = held.map_err(Fault::from)?.bytes();
        let is_whole = taken > held && is_due(Footprint::new(taken), 0);
        Ok(is_whole.then(|| keys.sowing()).flatten())
    }

    /// Writes all its keys with `sowing` in place of `keys`, and gives them with
    /// `tree`, that over what the one that takes it has, made the one over them.
    ///
    /// # Errors
    ///
    /// As [`Self::given`].
    fn sown(
        &self,
        mut keys: Fielded,
        mut tree: StateTree,
        sowing: &Sowing,
    ) -> io::Result<(Fielded, StateTree)> {
        let stretches = self.stretches().collect();
        let sown = oleaph_hands::split(stretches, oleaph_hands::most(), |stretch: Stretch<'_>| {
            let between = (stretch.prior.map(Twig::last), stretch.next.map(Twig::first));
            let sown = sowing.write(between, stretch.leaves(&keys)?);
            sown.map_err(|error| io::Error::from(Fault::from(error)))
        });
        let plots = keys.sow(sown?).map_err(Fault::from)?;
        tree.sow(keys.fields(), plots).map_err(Fault::from)?;
        self.check(&tree)?;
        Ok((keys, tree))
    }

    /// Checks that its keys are those of the state, and that `tree` is over
    /// them.
    fn check(&self, tree: &StateTree) -> io::Result<()> {
        let twigs = self.loads.iter().map(|(_, load)| load.twig().clone());
        let whole = [Twig::root(&twigs.collect::<Vec<_>>()), tree.whole()];
        let is_named = whole == [Some(self.keys); 2];
        is_named.then_some(()).ok_or_else(Self::another)
    }

    /// Its keys in stretches to take side by side.
    fn stretches(&self) -> impl Iterator<Item = Stretch<'_>> {
        let mut rest = self.loads.as_slice();
        let mut prior = None;
        std::iter::from_fn(move || {
            let mut bytes = 0_usize;
            let within = rest.iter().take(Stretch::MOST).take_while(|(_, load)| {
                let is_within = bytes < Stretch::BYTES;
                bytes = bytes.saturating_add(load.weight());
                is_within
            });
            let (loads, after) = rest.split_at_checked(within.count())?;
            let (_, last) = loads.last()?;
            rest = after;
            let prior = prior.replace(last.twig());
            let next = rest.first().map(|(_, load)| load.twig());
            Some(Stretch { prior, loads, next })
        })
    }

    /// That it is not the state it was to be.
    pub(crate) fn another() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "the state is not the one named")
    }

    /// Its manifest.
    ///
    /// # Errors
    ///
    /// When the chunks are not framed.
    pub(crate) fn manifest(&self) -> Result<Manifest, DecodeError> {
        let chunks = Framed::read(&self.framed)?.chunks();
        Ok(Manifest::over(chunks, self.listed().collect(), self.keys))
    }
}

/// Some of the keys of a [`Haul`], side by side.
#[derive(Debug, Clone, Copy)]
struct Stretch<'h> {
    /// The subtree before them.
    prior: Option<&'h Twig>,
    loads: &'h [Placed],
    /// The one after them.
    next: Option<&'h Twig>,
}

impl Stretch<'_> {
    /// About how many bytes one reads: several are in memory together.
    const BYTES: usize = 4 << 20;

    /// How many subtrees one is of at most: each may read a page.
    const MOST: usize = 1024;

    /// What its keys are to hold, where the one that takes them has `own`.
    ///
    /// # Errors
    ///
    /// When they cannot be read.
    fn leaves(&self, own: &Fielded) -> io::Result<StateLeaves> {
        let mut leaves = StateLeaves::new();
        for (_, load) in self.loads {
            leaves.extend(match load {
                Load::Own(twig) => own.leaves(twig.first(), twig.last()).map_err(Fault::from)?,
                Load::Taken(_, taken) => taken.read()?,
            });
        }
        Ok(leaves)
    }
}

/// Why some keys were not taken.
struct Untaken(io::Error);

impl From<io::Error> for Untaken {
    fn from(error: io::Error) -> Self {
        Self(error)
    }
}

impl From<PagedError> for Untaken {
    fn from(error: PagedError) -> Self {
        Self(Fault::from(error).into())
    }
}

/// A member that takes a state, as it was before.
#[derive(Debug, Clone, Copy)]
struct Taking<'o, O> {
    /// The tree over what it has.
    before: &'o StateTree,
    /// What it has, where what the state says of that is to be looked at
    /// again.
    unsure: Option<&'o O>,
}

impl<O: Owns> Taking<'_, O> {
    /// Has `mending` go on through `stretch`.
    fn take(&self, mending: &mut Mending, stretch: &Stretch<'_>) -> Result<(), Untaken> {
        self.each(stretch, |part| Ok(mending.take(part)?))
    }

    /// Has `take` take what the keys of `stretch` are to become, a part at a
    /// time, in order.
    fn each(
        &self,
        stretch: &Stretch<'_>,
        mut take: impl FnMut(Mend) -> Result<(), Untaken>,
    ) -> Result<(), Untaken> {
        // What it took goes together: each time, the keys that are between
        // are looked for.
        let (mut taken, mut bytes) = (StateLeaves::new(), 0_usize);
        let mut together = Between::Nothing;
        let mut prior = stretch.prior;
        for (between, load) in stretch.loads {
            let between = self.unsure.map_or(*between, |_| Between::Unsought);
            let twig = load.twig();
            let part = load.part(|own| self.unsure.is_none_or(|unsure| unsure.holds(own)))?;
            let other = if let Mend::Are(leaves) = part {
                bytes = bytes.saturating_add(leaves.weigh());
                taken.extend(leaves);
                together = together.max(between);
                None
            } else {
                let adjoins = |before: &Twig| self.before.adjoins(before.last(), twig.first());
                let further = between == Between::Nothing || prior.is_some_and(adjoins);
                // To look for keys between them would read a page or two.
                let further = further.then(|| Mend::Further(twig.last().to_vec()));
                Some(further.unwrap_or(part))
            };
            prior = Some(twig);
            if other.is_none() && bytes < Haul::BULK {
                continue;
            }
            bytes = 0;
            let are = together.mend(mem::take(&mut taken));
            together = Between::Nothing;
            for next in std::iter::once(are).chain(other) {
                take(next)?;
            }
        }
        take(together.mend(taken))
    }
}

/// Some of what a [`Mending`] changed, on its way into files, so that it can
/// go from memory.
#[derive(Debug, Default)]
enum Relief {
    #[default]
    Nothing,
    /// To be written.
    Due(Gathering),
    /// In files, which are to be gone by.
    Written(Gathered),
}

impl Relief {
    /// Writes it, while the keys go on changing.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    fn write(self) -> Result<Self, PagedError> {
        match self {
            Self::Due(gathering) => gathering.write().map(Self::Written),
            Self::Nothing | Self::Written(_) => Ok(self),
        }
    }

    /// Has `mending`, and `tree`, that over its keys, go by the files it is in.
    ///
    /// # Errors
    ///
    /// When a file cannot be read: both are then of no use.
    fn settle(self, mending: &mut Mending, tree: &mut StateTree) -> Result<(), PagedError> {
        if let Self::Written(gathered) = self {
            tree.write(&mending.written(), mending.fields())?;
            mending.install(&gathered)?;
            tree.replant(&gathered, mending.since(&gathered))?;
        }
        Ok(())
    }

    /// Settles it, and gives what of `mending` is to be written next, whenever
    /// `is_due` says so. What is more than may wait is written here.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: both are then of no use.
    fn next(
        self,
        (mending, tree): (&mut Mending, &mut StateTree),
        is_due: impl Fn(&Mending) -> bool,
    ) -> Result<Self, PagedError> {
        let mut settling = self;
        loop {
            settling.settle(mending, tree)?;
            let next = is_due(mending).then(|| mending.gathering()).flatten();
            let Some(gathering) = next else {
                return Ok(Self::Nothing);
            };
            let due = Self::Due(gathering);
            // It stays in memory while the next keys come.
            if !mending.is_behind() {
                return Ok(due);
            }
            settling = due.write()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::merkle::{Digest, Twig};
    use oleaph_storage::{
        Command, Fielded, Gathers as _, Housing as _, Keys as _, KvState, Mend, Mending, Retention,
        Sows as _, StateLeaves, Version, WriteBatch,
    };

    use super::{
        Between, Fault, Haul, Height, Load, Owns, Relief, Spool, Spooled, StateTree, Stretch,
        Taking,
    };

    /// The keys `keys`, each holding `len` bytes.
    fn held(keys: std::ops::Range<u16>, len: usize) -> StateLeaves {
        let mut state = KvState::new(Retention::DEFAULT);
        let put = WriteBatch::new().put("any", vec![7; len]);
        let _applied = state.apply(Version::new(1), Command::Kv(put));
        let (_, versions) = state.all_versions().next().unwrap().unwrap();
        let mut content = Vec::new();
        versions.encode(&mut content).unwrap();
        let labels = keys.map(|key| Fielded::label(&key.to_be_bytes()));
        labels.map(|label| (label, content.clone())).collect()
    }

    /// The subtree of the key `key` alone.
    fn twig(key: u16) -> Twig {
        Twig::over(&held(key..key.saturating_add(1), 1), Fielded::named).unwrap()
    }

    #[test]
    fn keys_are_taken_in_stretches_of_some_bytes_or_some_subtrees() {
        // Six of a MiB and a little each, in a file, then those it has.
        let dir = tempfile::tempdir().unwrap();
        let mut spool = Spool::new(dir.path().join("waits"));
        let large = (0..6).map(|key| Load::taken(held(key..key + 1, 1 << 20), &mut spool));
        let mut loads: Vec<_> = large.map(Option::unwrap).collect();
        loads.extend((6..1500).map(|key| Load::Own(twig(key))));
        let haul = Haul::new((Vec::new(), Vec::new()), twig(0).hash(), loads);
        let stretches: Vec<_> = haul.stretches().collect();
        let sizes: Vec<_> = stretches
            .iter()
            .map(|stretch| stretch.loads.len())
            .collect();
        assert_eq!(sizes, [4, Stretch::MOST, 1500 - 4 - Stretch::MOST]);
        let first = |stretch: &Stretch<'_>| stretch.loads[0].1.twig().first().to_vec();
        let prior = |stretch: &Stretch<'_>| stretch.prior.map(|prior| prior.first().to_vec());
        let label = |key: usize| Fielded::label(&u16::try_from(key).unwrap().to_be_bytes());
        let [one, two, three] = stretches.as_slice() else {
            panic!("three of them");
        };
        assert_eq!((prior(one), first(one)), (None, label(0)));
        assert_eq!((prior(two), first(two)), (Some(label(3)), label(4)));
        let last = 4 + Stretch::MOST;
        assert_eq!(
            (prior(three), first(three)),
            (Some(label(last - 1)), label(last))
        );
    }

    /// One key, which is to weigh `weight` with its label.
    fn taken(key: u16, weight: usize) -> Load {
        let (label, _) = held(key..key.saturating_add(1), 0).remove(0);
        let content = vec![0; weight.saturating_sub(label.len())];
        Load::Taken(twig(key), Spooled::Here(vec![(label, content)]))
    }

    #[test]
    fn a_stretch_is_of_as_many_bytes_as_it_may_be_and_no_more_after() {
        let loads = (0..3).map(|key| taken(key, Stretch::BYTES));
        let haul = Haul::new((Vec::new(), Vec::new()), twig(0).hash(), loads.collect());
        let sizes = haul.stretches().map(|stretch| stretch.loads.len());
        assert_eq!(sizes.collect::<Vec<_>>(), [1, 1, 1]);
    }

    #[test]
    fn what_came_is_taken_some_bytes_at_a_time() {
        let loads = (0..5).map(|key| taken(key, Haul::BULK.div_euclid(2)));
        let haul = Haul::new((Vec::new(), Vec::new()), twig(0).hash(), loads.collect());
        let before = StateTree::default();
        let none = |_: &Twig| false;
        let taking = Taking {
            before: &before,
            unsure: Some(&none),
        };
        let stretch = haul.stretches().next().unwrap();
        let mut sizes = Vec::new();
        let done = taking.each(&stretch, |part| {
            if let Mend::Are(leaves) = part {
                sizes.push(leaves.len());
            }
            Ok(())
        });
        assert!(done.is_ok());
        assert_eq!(sizes, [2, 2, 1]);
        assert!(Load::Own(twig(1)).part(none).is_err(), "it has it not");
        assert!(Load::Own(twig(1)).part(|_| true).is_ok());
    }

    /// One that has all that it is asked for, at a height.
    struct Having(Option<Height>);

    impl Owns for Having {
        fn holds(&self, _: &Twig) -> bool {
            true
        }

        fn tips(&self, _: &Twig) -> Vec<Digest> {
            Vec::new()
        }

        fn at(&self) -> Option<Height> {
            self.0
        }
    }

    #[test]
    fn a_state_goes_by_what_was_found_only_at_the_height_it_was_found_at() {
        let mut mending = Mending::new(Fielded::default(), Version::new(1));
        mending.take(Mend::Are(held(0..10, 1))).unwrap();
        let mut before = StateTree::default();
        before.write(&mending.written(), mending.fields()).unwrap();
        let keys = mending.finish();
        let label = |key: u16| Fielded::label(&key.to_be_bytes());
        assert!(before.adjoins(&label(4), &label(5)));
        assert!(!before.adjoins(&label(4), &label(6)));
        // A state without the key 5, of which it is said that nothing goes.
        let rest = [held(0..5, 1), held(6..10, 1)].concat();
        let whole = Twig::over(&rest, Fielded::named).unwrap().hash();
        let given = |by: Option<Height>, at: Option<Height>| {
            let loads = (0..10).filter(|key| *key != 5);
            let loads = loads.map(|key| (Between::Nothing, Load::Own(twig(key))));
            let haul = Haul::placed((Vec::new(), Vec::new(), whole), by, loads.collect());
            haul.given(keys.clone(), (&before, &Having(at)), |_, _| false)
                .is_ok()
        };
        let [third, fourth] = [3, 4].map(|at| Some(Height::new(at)));
        assert!(!given(third, third), "it need not look");
        assert!(given(third, fourth), "it went on");
        assert!(given(None, None) && given(None, third) && given(third, None));
    }

    #[test]
    fn what_changed_leaves_memory_while_more_comes_unless_that_is_much() {
        let dir = tempfile::tempdir().unwrap();
        let mut own = Fielded::default();
        own.house(dir.path()).unwrap();
        let mut mending = Mending::new(own, Version::new(1));
        let mut tree = StateTree::default();
        let mut relief = Relief::Nothing;
        // The keys of a MiB each that come, whether what waits is due, whether
        // some is to be written while the next come, and how much waits then.
        let steps = [
            (0..2, true, false, 2..=2),
            (2..18, false, false, 18..=18),
            (18..20, true, true, 20..=20),
            (20..40, true, true, 17..=32),
            // Some of it is written at once.
            (40..70, true, true, 17..=32),
        ];
        for (keys, is_due, stays, waiting) in steps {
            mending
                .take(Mend::Are(held(keys.clone(), 1 << 20)))
                .unwrap();
            relief = relief.write().unwrap();
            relief = relief.next((&mut mending, &mut tree), |_| is_due).unwrap();
            assert_eq!(matches!(relief, Relief::Due(_)), stays, "{keys:?}");
            let left = mending.changed().bytes() >> 20;
            assert!(waiting.contains(&left), "{left} MiB after {keys:?}");
        }
        let last = relief.write().unwrap();
        last.settle(&mut mending, &mut tree).unwrap();
        mending.end().unwrap();
        tree.write(&mending.written(), mending.fields()).unwrap();
        let all = Twig::over(&held(0..70, 1 << 20), Fielded::named).unwrap();
        assert_eq!(tree.whole(), Some(all.hash()));
    }

    /// What one that has `own` in files, and the tree over them, makes of
    /// `haul`.
    fn made(own: Fielded, haul: &Haul) -> std::io::Result<(Fielded, StateTree)> {
        let mut before = StateTree::default();
        let all = own.leaves(&Fielded::label(&[]), &Fielded::label(&[u8::MAX; 3]));
        let leaves = all.map_err(Fault::from)?.into_iter();
        let named = leaves.map(|(label, content)| (label, Fielded::named(&content)));
        let written = before.write(&named.collect::<Vec<_>>(), own.fields());
        written.map_err(Fault::from)?;
        haul.given(own, (&before, &Having(None)), |_, _| true)
    }

    #[test]
    fn keys_that_are_mostly_others_are_written_into_files_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let housed = || {
            let mut own = Fielded::default();
            own.house(dir.path()).unwrap();
            let mut mending = Mending::new(own, Version::new(1));
            mending.take(Mend::Are(held(3..9, 1 << 10))).unwrap();
            mending.finish()
        };
        // One of those it has stays, the others go, and there are more.
        let stays = held(5..6, 1 << 10);
        let over = |leaves: &StateLeaves| Twig::over(leaves, Fielded::named).unwrap();
        let mut spool = Spool::default();
        let mut loads = vec![Load::taken(held(0..3, 1 << 20), &mut spool).unwrap()];
        loads.push(Load::Own(over(&stays)));
        loads.extend((16_u16..40).map(|key| {
            let next = key..key.saturating_add(1);
            Load::taken(held(next, 1 << 20), &mut spool).unwrap()
        }));
        let all: Vec<_> = loads.iter().map(|load| load.twig().clone()).collect();
        let root = Twig::root(&all).unwrap();
        let haul = Haul::new((Vec::new(), Vec::new()), root, loads.clone());
        let (keys, tree) = made(housed(), &haul).unwrap();
        assert_eq!(keys.waiting(), 0, "none came by way of memory");
        assert!(keys.fields().unwrap().ids().count() > 4, "several wrote");
        let whole = [held(0..3, 1 << 20), stays, held(16..40, 1 << 20)].concat();
        let every = keys.leaves(&Fielded::label(&[]), &Fielded::label(&[u8::MAX; 3]));
        assert_eq!(every.unwrap(), whole);
        assert_eq!(tree.whole(), Some(root));
        let mut mending = Mending::new(Fielded::default(), Version::new(1));
        mending.take(Mend::Are(whole)).unwrap();
        let newest = Version::new(1);
        let weighs = mending.finish().footprint(newest).unwrap();
        assert_eq!(keys.footprint(newest).unwrap(), weighs);
        // Without one of them they are not the keys of the state.
        let _gone = loads.pop();
        let fewer = Haul::new((Vec::new(), Vec::new()), root, loads);
        assert!(made(housed(), &fewer).is_err());
    }

    #[test]
    fn only_what_is_more_than_it_has_takes_the_place_of_that_whole() {
        let dir = tempfile::tempdir().unwrap();
        let mut own = Fielded::default();
        own.house(dir.path()).unwrap();
        let mut mending = Mending::new(own, Version::new(1));
        mending.take(Mend::Are(held(0..4, 1 << 10))).unwrap();
        let keys = mending.finish();
        let has = keys.footprint(Version::new(1)).unwrap().bytes();
        let load = |len| Load::taken(held(0..1, len), &mut Spool::default()).unwrap();
        let as_much = usize::try_from(has).unwrap() - load(0).weight();
        for (len, is_whole) in [(as_much, false), (as_much + 1, true)] {
            let load = load(len);
            let root = load.twig().hash();
            let haul = Haul::new((Vec::new(), Vec::new()), root, vec![load]);
            let sowing = haul.sowing(&keys, |_, _| true).unwrap();
            assert_eq!(sowing.is_some(), is_whole, "{len}");
            assert!(haul.sowing(&keys, |_, _| false).unwrap().is_none());
        }
    }
}
