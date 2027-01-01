//! A state taken from the others, which may be larger than a member's
//! memory: the keys it took wait in a file until all of it is there.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io;
use std::mem;
use std::path::PathBuf;
use std::sync::Arc;

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::{Digest, Twig};
#[cfg(test)]
use oleaph_graph::Roots;
use oleaph_graph::{Listed, Renewal, Unrenewed};
#[cfg(test)]
use oleaph_shard::FieldedShard;
use oleaph_storage::{
    Fielded, Footprint, Gathered, Gathering, Mend, Mending, PagedError, StateLeaves, Version,
};
use oleaph_wal::disk::Scratch;

use crate::checkpoint::{Framed, Manifest};
use crate::rejection::Fault;
use crate::replica::certified::{Between, Near, StateTree, Touched};
use crate::replica::pieces::{read_leaves, write_leaves};
#[cfg(test)]
use crate::replica::states::leaves;
use crate::replica::states::{Grown, undecodable};
use crate::view::Height;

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

/// Where the keys that a member took wait: the first in memory, and the rest
/// in a file that goes with the last of them.
#[derive(Debug, Default)]
pub(crate) struct Spool {
    /// Where the file is to be: without it, all of them stay in memory.
    dir: Option<PathBuf>,
    /// How many bytes may wait in memory yet.
    room: usize,
    file: Option<Arc<Scratch>>,
}

/// What waits in a [`Spool`].
#[derive(Debug, Clone)]
pub(crate) enum Spooled<T = StateLeaves> {
    Here(T),
    /// In the file, so many bytes from there on.
    There(Arc<Scratch>, u64, usize),
}

/// What can wait in a file.
pub(crate) trait Waits: Clone {
    /// How many bytes it takes in memory.
    fn weigh(&self) -> usize;

    /// The bytes to write.
    ///
    /// # Errors
    ///
    /// When it has too many parts.
    fn bytes(&self) -> io::Result<Cow<'_, [u8]>>;

    /// What was written as `bytes`.
    ///
    /// # Errors
    ///
    /// When they are none.
    fn of(bytes: Vec<u8>) -> io::Result<Self>;
}

impl Waits for StateLeaves {
    fn weigh(&self) -> usize {
        let sizes = self.iter();
        sizes
            .map(|(label, content)| label.len().saturating_add(content.len()))
            .sum()
    }

    fn bytes(&self) -> io::Result<Cow<'_, [u8]>> {
        let mut bytes = Vec::new();
        write_leaves(self, &mut bytes)?;
        Ok(Cow::Owned(bytes))
    }

    fn of(bytes: Vec<u8>) -> io::Result<Self> {
        read_leaves(&bytes).map_err(undecodable)
    }
}

/// A chunk.
impl Waits for Vec<u8> {
    fn weigh(&self) -> usize {
        self.len()
    }

    fn bytes(&self) -> io::Result<Cow<'_, [u8]>> {
        Ok(Cow::Borrowed(self))
    }

    fn of(bytes: Vec<u8>) -> io::Result<Self> {
        Ok(bytes)
    }
}

impl Spool {
    /// How many bytes wait in memory.
    const ROOM: usize = 16 << 20;

    /// One whose file is in the directory `dir`.
    pub(crate) const fn new(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            room: Self::ROOM,
            file: None,
        }
    }

    /// Has `it` wait: in memory too when the file cannot be written.
    pub(crate) fn keep<T: Waits>(&mut self, it: T) -> Spooled<T> {
        let room = self.room.checked_sub(it.weigh());
        if let (Some(room), Some(_)) = (room, &self.dir) {
            self.room = room;
            return Spooled::Here(it);
        }
        let written = self.write(&it).ok().flatten();
        written.unwrap_or(Spooled::Here(it))
    }

    /// Writes `it` at the end of the file, if it may have one.
    fn write<T: Waits>(&mut self, it: &T) -> io::Result<Option<Spooled<T>>> {
        let Some(dir) = &self.dir else {
            return Ok(None);
        };
        let file = match &self.file {
            Some(file) => Arc::clone(file),
            None => Arc::new(Scratch::within(dir)?),
        };
        let bytes = it.bytes()?;
        let at = file.add(&bytes)?;
        self.file = Some(Arc::clone(&file));
        Ok(Some(Spooled::There(file, at, bytes.len())))
    }
}

impl<T: Waits> Spooled<T> {
    /// What waits.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub(crate) fn read(&self) -> io::Result<T> {
        match self {
            Self::Here(it) => Ok(it.clone()),
            Self::There(file, at, len) => T::of(file.read(*at, *len)?),
        }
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
        Some(Self::Taken(twig, spool.keep(leaves)))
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
            Self::Taken(_, Spooled::Here(leaves)) => leaves.weigh(),
            Self::Taken(_, Spooled::There(_, _, len)) => *len,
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

    /// The keys, as one without any takes them.
    #[cfg(test)]
    pub(crate) fn all(&self) -> Fielded {
        let own = super::Ledger::new(oleaph_shard::ShardState::default());
        let given = self.given(Fielded::default(), (&own.tree, &own), |_| false);
        given.unwrap().0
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
        is_due: impl Fn(&Mending) -> bool,
    ) -> io::Result<(Fielded, StateTree)> {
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
            let next = relief.next((&mut mending, &mut tree), &is_due);
            relief = next.map_err(Fault::from)?;
        }
        let last = relief.write().map_err(Fault::from)?;
        last.settle(&mut mending, &mut tree).map_err(Fault::from)?;
        mending.end().map_err(Fault::from)?;
        tree.write(&mending.written(), mending.fields())
            .map_err(Fault::from)?;
        let twigs: Vec<Twig> = self
            .loads
            .iter()
            .map(|(_, load)| load.twig().clone())
            .collect();
        let whole = [Twig::root(&twigs), tree.whole()];
        if whole != [Some(self.keys); 2] {
            return Err(Self::another());
        }
        Ok((mending.finish(), tree))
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
            Some(Stretch { prior, loads })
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
}

impl Stretch<'_> {
    /// About how many bytes one reads: several are in memory together.
    const BYTES: usize = 4 << 20;

    /// How many subtrees one is of at most: each may read a page.
    const MOST: usize = 1024;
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
        Command, Fielded, Housing as _, KvState, Mend, Mending, Retention, StateLeaves, Version,
        WriteBatch,
    };

    use super::{
        Between, Haul, Height, Load, Owns, Relief, Spool, Spooled, StateTree, Stretch, Taking,
        Waits,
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
        // Six of a MiB and a little each, some in a file, then those it has.
        let dir = tempfile::tempdir().unwrap();
        let mut spool = Spool {
            room: 3 << 20,
            ..Spool::new(dir.path().to_path_buf())
        };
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
            haul.given(keys.clone(), (&before, &Having(at)), |_| false)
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

    fn leaves(content: u8) -> StateLeaves {
        vec![(vec![content], vec![content; 60]), (vec![200], Vec::new())]
    }

    /// Has five of what `make` makes wait, where there is room for two.
    fn wait<T: Waits + PartialEq + std::fmt::Debug>(make: impl Fn(u8) -> T) {
        let dir = tempfile::tempdir().unwrap();
        let first = Spool::new(dir.path().to_path_buf()).keep(leaves(0));
        assert!(matches!(first, Spooled::Here(_)), "there is room at first");
        let mut spool = Spool {
            room: 2 * 62,
            ..Spool::new(dir.path().to_path_buf())
        };
        let kept: Vec<_> = (0..5).map(|at| spool.keep(make(at))).collect();
        let is_here = |one: &Spooled<T>| matches!(one, Spooled::Here(_));
        let here: Vec<_> = kept.iter().map(is_here).collect();
        assert_eq!(here, [true, true, false, false, false]);
        drop(spool);
        // In any order, and again.
        for at in [4_u8, 0, 2, 3, 2] {
            assert_eq!(kept[usize::from(at)].read().unwrap(), make(at));
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0, "it has no name");
    }

    #[test]
    fn what_has_no_room_in_memory_waits_in_a_file() {
        wait(leaves);
        wait(|at| vec![at; 62]);
    }

    #[test]
    fn without_a_file_all_wait_in_memory() {
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let nowhere = Spool {
            room: 0,
            ..Spool::new(gone)
        };
        for mut spool in [Spool::default(), nowhere] {
            let kept = spool.keep(leaves(1));
            assert!(matches!(&kept, Spooled::Here(_)));
            assert_eq!(kept.read().unwrap(), leaves(1));
        }
    }
}
