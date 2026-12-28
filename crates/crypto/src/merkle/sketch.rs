//! A subtree drawn as far as one needs it: some of its leaves, and by
//! their hashes alone the subtrees between those.
//!
//! One who keeps the leaves of a subtree elsewhere, and changes some again
//! and again, sketches it with those shown: a [`Sketch`] tells what the
//! whole [becomes](Sketch::update) when they change once more, and reads
//! none of the others.
//!
//! In the order of their keys, the bit that parts each part of a sketch
//! from the next is all of the tree's shape. So a sketch is a list, however
//! deep the tree is, and nothing here recurses.

use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};

use crate::merkle::bits::Position;
use crate::merkle::len::{put_len, read_len};
use crate::merkle::stand::{Growing, Stand, seam};
use crate::merkle::tree::Written;
use crate::merkle::{Digest, fork, leaf};

/// A run of leaves, by their places among all, that is a subtree of its
/// own, and its hash.
pub type Known = (Range<usize>, Digest);

/// A part of a sketch to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Drawn<'k> {
    /// A leaf to show: its key and the digest of its content.
    Leaf(&'k [u8], Digest),
    /// A subtree of which to show no leaf.
    Rest(Stand<'k>),
}

impl<'k> Drawn<'k> {
    /// How many leaves it has.
    #[must_use]
    pub const fn leaves(&self) -> usize {
        self.part().leaves()
    }

    /// Its smallest and its largest key.
    const fn ends(&self) -> (&'k [u8], &'k [u8]) {
        match self {
            Self::Leaf(key, _) => (key, key),
            Self::Rest(stand) => (stand.first(), stand.last()),
        }
    }

    /// The bit the branch at its top splits, unless it is one leaf.
    fn top(&self) -> Option<Position> {
        match self {
            Self::Leaf(..) => None,
            Self::Rest(stand) => stand.top(),
        }
    }

    const fn part(&self) -> Part<'k> {
        match self {
            Self::Leaf(key, digest) => Part::Leaf(key, *digest),
            Self::Rest(stand) => Part::Rest {
                leaves: stand.leaves(),
                hash: stand.hash(),
            },
        }
    }
}

/// Of a [`Seam`]'s bit: a hash follows.
const HASHED: u8 = 0x80;

/// A part of a sketch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Part<'k> {
    /// A leaf it shows: its key and the digest of its content.
    Leaf(&'k [u8], Digest),
    /// A subtree of which it shows no leaf.
    Rest {
        /// How many it has.
        leaves: usize,
        /// The hash of the subtree.
        hash: Digest,
    },
}

impl Part<'_> {
    /// How many leaves it has.
    #[must_use]
    pub const fn leaves(&self) -> usize {
        match self {
            Self::Leaf(..) => 1,
            Self::Rest { leaves, .. } => *leaves,
        }
    }

    fn hash(&self) -> Digest {
        match self {
            Self::Leaf(key, digest) => leaf(key, *digest),
            Self::Rest { hash, .. } => *hash,
        }
    }
}

/// The branch that parts one part from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seam {
    at: Position,
    /// Its hash, when leaves are shown on both of its sides: so a change to
    /// one leaf hashes none of the others again.
    hash: Option<Digest>,
}

/// What is on a side of a branch, by its place among the parts or among the
/// branches.
#[derive(Debug, Clone, Copy)]
enum Below {
    Part(usize),
    Fork(usize),
}

/// One of the sides of a branch over parts that lie in a row.
#[derive(Debug, Clone)]
struct Branch {
    below: Below,
    /// The parts below it.
    span: Range<usize>,
    /// How many of those are marked.
    marked: usize,
}

/// A branch over parts that lie in a row.
#[derive(Debug, Clone)]
struct Fork {
    at: Position,
    sides: [Branch; 2],
}

impl Fork {
    /// Its place among the seams.
    const fn seam(&self) -> usize {
        let [_, right] = &self.sides;
        right.span.start.saturating_sub(1)
    }

    /// The parts below it.
    const fn span(&self) -> Range<usize> {
        let [left, right] = &self.sides;
        left.span.start..right.span.end
    }

    /// How many of those are marked.
    const fn marked(&self) -> usize {
        let [left, right] = &self.sides;
        left.marked.saturating_add(right.marked)
    }

    /// Whether some are on either side.
    fn is_marked_on_both(&self) -> bool {
        self.sides.iter().all(|side| side.marked > 0)
    }
}

/// The branches over parts in a row, of which each is parted from the next
/// at one of `seams`: every one after those below it. Each part is marked if
/// `is_marked` says so.
fn forks(
    seams: impl ExactSizeIterator<Item = Position>,
    is_marked: impl Fn(usize) -> bool,
) -> Vec<Fork> {
    let mut forks: Vec<Fork> = Vec::with_capacity(seams.len());
    let mut join = |at, left: Branch, right: Branch| {
        let below = Below::Fork(forks.len());
        let fork = Fork {
            at,
            sides: [left, right],
        };
        let (span, marked) = (fork.span(), fork.marked());
        forks.push(fork);
        Branch {
            below,
            span,
            marked,
        }
    };
    let part = |at: usize| Branch {
        below: Below::Part(at),
        span: at..at.saturating_add(1),
        marked: usize::from(is_marked(at)),
    };
    let mut growing = Growing::new(part(0));
    for (seam, at) in seams.enumerate() {
        growing = growing.push(at, part(seam.saturating_add(1)), &mut join);
    }
    let _top = growing.finish(&mut join);
    forks
}

/// Whether the hash of a branch is needed, and what it is.
#[derive(Debug, Clone, Copy)]
enum Hash {
    Unasked,
    Asked,
    Found(Digest),
}

/// The hashes of some branches: [asked](Hashes::ask) for first, then
/// [found](Hashes::find) with as few others as can be.
struct Hashes<'f> {
    forks: &'f [Fork],
    hashes: Vec<Hash>,
}

impl<'f> Hashes<'f> {
    fn of(forks: &'f [Fork]) -> Self {
        Self {
            forks,
            hashes: vec![Hash::Unasked; forks.len()],
        }
    }

    /// Asks for that of `below`, if it is a branch.
    fn ask(&mut self, below: Below) {
        if let Below::Fork(at) = below
            && let Some(hash) = self.hashes.get_mut(at)
        {
            *hash = Hash::Asked;
        }
    }

    /// Finds those asked for: a branch whose hash is `known` needs none of
    /// those below it, any other needs both sides'. The hash of a part is
    /// what `part` says.
    fn find(
        &mut self,
        known: impl Fn(&Fork) -> Option<Digest>,
        part: &impl Fn(usize) -> Option<Digest>,
    ) {
        for (at, fork) in self.forks.iter().enumerate().rev() {
            if !matches!(self.hashes.get(at), Some(Hash::Asked)) {
                continue;
            }
            if let Some(found) = known(fork) {
                self.set(at, found);
            } else {
                fork.sides.iter().for_each(|side| self.ask(side.below));
            }
        }
        for (at, of) in self.forks.iter().enumerate() {
            let [left, right] = &of.sides;
            if matches!(self.hashes.get(at), Some(Hash::Asked))
                && let Some(left) = self.get(left.below, part)
                && let Some(right) = self.get(right.below, part)
            {
                self.set(at, fork(of.at, left, right));
            }
        }
    }

    fn set(&mut self, at: usize, found: Digest) {
        if let Some(hash) = self.hashes.get_mut(at) {
            *hash = Hash::Found(found);
        }
    }

    /// The hash of `below`, if it was found or `part` says it.
    fn get(&self, below: Below, part: &impl Fn(usize) -> Option<Digest>) -> Option<Digest> {
        match below {
            Below::Part(at) => part(at),
            Below::Fork(at) => match self.hashes.get(at)? {
                Hash::Found(hash) => Some(*hash),
                Hash::Unasked | Hash::Asked => None,
            },
        }
    }

    /// What is at the top, of one part or more.
    const fn top(&self) -> Below {
        match self.forks.len().checked_sub(1) {
            Some(last) => Below::Fork(last),
            None => Below::Part(0),
        }
    }
}

/// How many leaves are before each part, and in all, when the parts are of
/// `leaves` each.
fn before(leaves: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut before = Vec::with_capacity(leaves.size_hint().0.saturating_add(1));
    before.push(0_usize);
    let mut all = 0_usize;
    before.extend(leaves.map(|leaves| {
        all = all.saturating_add(leaves);
        all
    }));
    before
}

/// The leaves of the parts at `span`, with so many [`before`] each.
fn run(before: &[usize], span: &Range<usize>) -> Option<Range<usize>> {
    Some(*before.get(span.start)?..*before.get(span.end)?)
}

/// A subtree by some of its leaves, and the hashes of the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sketch<'k> {
    /// One at least.
    parts: Vec<Part<'k>>,
    /// One less than parts, each after the part of its place.
    seams: Vec<Seam>,
}

impl<'k> Sketch<'k> {
    /// Draws the subtree over `parts`, and says what it is: `None` when there
    /// are none, or they do not lie side by side in one tree, in the order of
    /// their keys.
    ///
    /// No run of leaves that is `known` is hashed again. One whose hash is
    /// another makes that of the whole wrong.
    #[must_use]
    pub fn draw(parts: &[Drawn<'k>], mut known: Vec<Known>) -> Option<(Self, Stand<'k>)> {
        let ends = (parts.first()?.ends().0, parts.last()?.ends().1);
        let mut seams = Vec::with_capacity(parts.len());
        let mut left: Option<(&[u8], Option<Position>)> = None;
        for part in parts {
            let ((first, last), top) = (part.ends(), part.top());
            if let Some(left) = left {
                seams.push(seam(left, (first, top))?);
            }
            left = Some((last, top));
        }
        let before = before(parts.iter().map(Drawn::leaves));
        let is_shown = |at: usize| matches!(parts.get(at), Some(Drawn::Leaf(..)));
        let forks = forks(seams.iter().copied(), is_shown);

        let place = |run: &Range<usize>| (run.start, run.end);
        known.sort_unstable_by_key(|(run, _)| place(run));
        let known = |fork: &Fork| {
            let run = place(&run(&before, &fork.span())?);
            let at = known.binary_search_by_key(&run, |(known, _)| place(known));
            Some(known.get(at.ok()?)?.1)
        };
        let hash_of = |at: usize| Some(parts.get(at)?.part().hash());
        // What it shows nothing of, below a branch over something it shows,
        // is a part of it, and a branch over some on both sides has a hash.
        let shown = forks.iter().filter(|fork| fork.marked() != 0);
        let rests = shown.flat_map(|fork| &fork.sides);
        let rests = rests.filter(|side| side.marked == 0);
        let mut hashes = Hashes::of(&forks);
        hashes.ask(hashes.top());
        rests.clone().for_each(|rest| hashes.ask(rest.below));
        for (at, fork) in forks.iter().enumerate() {
            if fork.is_marked_on_both() {
                hashes.ask(Below::Fork(at));
            }
        }
        hashes.find(known, &hash_of);
        let root = hashes.get(hashes.top(), &hash_of)?;
        let stand = Stand::known(ends, *before.last()?, root);

        // How far each of its parts goes, by where it starts.
        let mut drawn: Vec<Option<(usize, Part<'k>)>> = parts
            .iter()
            .enumerate()
            .map(|(at, part)| Some((at.saturating_add(1), part.part())))
            .collect();
        let whole = (forks.last().is_none_or(|top| top.marked() == 0) && !is_shown(0))
            .then_some((0..parts.len(), root));
        let rests = rests.map(|rest| Some((rest.span.clone(), hashes.get(rest.below, &hash_of)?)));
        for rest in rests.chain(whole.map(Some)) {
            let (span, hash) = rest?;
            let leaves = run(&before, &span)?.len();
            *drawn.get_mut(span.start)? = Some((span.end, Part::Rest { leaves, hash }));
        }
        let mut between = vec![None; seams.len()];
        for (at, fork) in forks.iter().enumerate() {
            if fork.is_marked_on_both() {
                *between.get_mut(fork.seam())? = hashes.get(Below::Fork(at), &hash_of);
            }
        }
        let mut sketch = Self {
            parts: Vec::with_capacity(parts.len()),
            seams: Vec::with_capacity(seams.len()),
        };
        let mut start = 0;
        while let Some((end, part)) = drawn.get_mut(start).and_then(Option::take) {
            if let Some(seam) = start.checked_sub(1) {
                sketch.seams.push(Seam {
                    at: *seams.get(seam)?,
                    hash: *between.get(seam)?,
                });
            }
            sketch.parts.push(part);
            start = end;
        }
        Some((sketch, stand))
    }

    /// The leaves it shows, in the order of their keys, each with the digest
    /// of its content.
    pub fn leaves(&self) -> impl Iterator<Item = (&'k [u8], Digest)> {
        self.parts.iter().filter_map(|part| match part {
            Part::Leaf(key, digest) => Some((*key, *digest)),
            Part::Rest { .. } => None,
        })
    }

    /// Its parts, in the order of their keys.
    pub fn parts(&self) -> impl Iterator<Item = Part<'k>> {
        self.parts.iter().copied()
    }

    /// The runs of leaves of which it shows several and has the hash.
    #[must_use]
    pub fn shown(&self) -> Vec<Known> {
        if self.seams.iter().all(|seam| seam.hash.is_none()) {
            return Vec::new();
        }
        let before = before(self.parts.iter().map(Part::leaves));
        let hashed = self.forks(|_| false).into_iter().filter_map(|fork| {
            let hash = self.seams.get(fork.seam())?.hash?;
            Some((run(&before, &fork.span())?, hash))
        });
        hashed.collect()
    }

    /// The branches over its parts, those marked that `is_marked` says.
    fn forks(&self, is_marked: impl Fn(usize) -> bool) -> Vec<Fork> {
        forks(self.seams.iter().map(|seam| seam.at), is_marked)
    }

    /// Changes the contents of leaves it shows to those `written`, keys in
    /// order, and says the hash of the subtree since. `None` when one of
    /// them is not shown, or is to hold nothing: that takes the other leaves.
    #[must_use]
    pub fn update(&self, written: &[Written]) -> Option<(Self, Digest)> {
        let mut parts = self.parts.iter().enumerate();
        let changed = written.iter().map(|(key, digest)| {
            let is_it =
                |part: &Part<'_>| matches!(part, Part::Leaf(of, _) if *of == key.as_slice());
            Some((parts.find(|(_, part)| is_it(part))?.0, (*digest)?))
        });
        let changed: Vec<(usize, Digest)> = changed.collect::<Option<_>>()?;
        let mut now = self.clone();
        for (at, digest) in &changed {
            if let Some(Part::Leaf(_, held)) = now.parts.get_mut(*at) {
                *held = *digest;
            }
        }
        let forks = self.forks(|at| changed.binary_search_by_key(&at, |(at, _)| *at).is_ok());
        let mut hashes = Hashes::of(&forks);
        hashes.ask(hashes.top());
        let same = |fork: &Fork| self.seams.get(fork.seam())?.hash;
        let known = |fork: &Fork| Some(fork).filter(|fork| fork.marked() == 0).and_then(same);
        let part = |at: usize| now.parts.get(at).map(Part::hash);
        hashes.find(known, &part);
        let hash = hashes.get(hashes.top(), &part)?;
        for (at, fork) in forks
            .iter()
            .enumerate()
            .filter(|(_, fork)| fork.marked() > 0)
        {
            let found = hashes.get(Below::Fork(at), &part)?;
            if let Some(held) = &mut now.seams.get_mut(fork.seam())?.hash {
                *held = found;
            }
        }
        Some((now, hash))
    }

    /// Writes it at the end of `out`.
    ///
    /// # Errors
    ///
    /// When it is of more parts, or longer keys, than can be written.
    pub fn put(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        // About what a part takes with its seam.
        out.reserve(self.parts.len().saturating_mul(64));
        put_len(out, self.parts.len())?;
        let seams = self.seams.iter().map(Some).chain([None]);
        for (part, seam) in self.parts.iter().zip(seams) {
            match part {
                Part::Leaf(key, digest) => {
                    put_len(out, 0)?;
                    put_len(out, key.len())?;
                    out.extend_from_slice(key);
                    out.extend_from_slice(digest.as_bytes());
                }
                Part::Rest { leaves, hash } => {
                    put_len(out, *leaves)?;
                    out.extend_from_slice(hash.as_bytes());
                }
            }
            let Some(Seam { at, hash }) = seam else {
                continue;
            };
            let byte = usize::try_from(at.byte()).map_err(std::io::Error::other)?;
            put_len(out, byte)?;
            out.push(at.bit().saturating_add(hash.map_or(0, |_| HASHED)));
            out.extend(hash.iter().flat_map(Digest::as_bytes));
        }
        Ok(())
    }

    /// Reads what [`Sketch::put`] wrote.
    ///
    /// # Errors
    ///
    /// When `reader` holds something else.
    pub fn read(reader: &mut Reader<'k>) -> Result<Self, DecodeError> {
        let count = read_len(reader)?;
        // None takes less than a hash.
        let most = count.min(reader.remaining().div_euclid(32));
        let (mut parts, mut seams) = (Vec::with_capacity(most), Vec::with_capacity(most));
        for place in 0..count {
            if place > 0 {
                let byte = u32::try_from(read_len(reader)?).map_err(|_| DecodeError::Invalid)?;
                let bit = reader.read::<u8>()?;
                let at = Position::new(byte, bit & !HASHED).ok_or(DecodeError::Invalid)?;
                let hash = (bit & HASHED > 0).then(|| reader.read().map(Digest::new));
                let hash = hash.transpose()?;
                seams.push(Seam { at, hash });
            }
            parts.push(match read_len(reader)? {
                0 => {
                    let len = read_len(reader)?;
                    Part::Leaf(reader.take(len)?, Digest::new(reader.read()?))
                }
                leaves => Part::Rest {
                    leaves,
                    hash: Digest::new(reader.read()?),
                },
            });
        }
        if parts.is_empty() {
            return Err(DecodeError::Invalid);
        }
        Ok(Self { parts, seams })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Range;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Drawn, Known, Part, Sketch};
    use crate::merkle::{Digest, Stand, Tree, Written, parting};

    /// Leaves, each with the digest of its content and whether it is shown.
    type Model = BTreeMap<Vec<u8>, (Digest, Look)>;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Look {
        Shown,
        Hidden,
    }

    fn digest(content: u8) -> Digest {
        Digest::of(&[content])
    }

    fn model() -> impl Strategy<Value = Model> {
        let short = proptest::collection::vec(0u8..4, 0..5);
        let long = (0u8..3, 0u8..3).prop_map(|(a, b)| [vec![a; 300], vec![b]].concat());
        let look = prop_oneof![1 => Just(Look::Shown), 3 => Just(Look::Hidden)];
        let held = (any::<u8>().prop_map(digest), look);
        proptest::collection::btree_map(prop_oneof![9 => short, 1 => long], held, 1..60)
    }

    fn root(model: &Model) -> Digest {
        let mut tree = Tree::new();
        for (key, (digest, _)) in model {
            assert_eq!(tree.insert(key, *digest), None, "a new key");
        }
        tree.root()
    }

    /// A part for each leaf.
    fn singly(model: &Model) -> Vec<Drawn<'_>> {
        model
            .iter()
            .map(|(key, (digest, look))| match look {
                Look::Shown => Drawn::Leaf(key, *digest),
                Look::Hidden => Drawn::Rest(Stand::leaf(key, *digest)),
            })
            .collect()
    }

    /// A part for each subtree of which nothing is shown, as large as it
    /// can be.
    fn coarsely(model: &Model) -> Vec<Drawn<'_>> {
        let leaves: Vec<_> = model.iter().collect();
        let (mut parts, mut pending) = (Vec::new(), vec![leaves.as_slice()]);
        while let Some(run) = pending.pop() {
            let is_hidden = run.iter().all(|(_, (_, look))| *look == Look::Hidden);
            if is_hidden {
                let hidden = run.iter().map(|(key, (of, _))| Stand::leaf(key, *of));
                parts.push(Drawn::Rest(Stand::over(hidden).unwrap()));
            } else if let Some(left) = parting(run, |(key, _)| key.as_slice()) {
                let (left, right) = run.split_at(left);
                pending.extend([right, left]);
            } else {
                parts.push(Drawn::Leaf(run[0].0, run[0].1.0));
            }
        }
        parts
    }

    fn draw(model: &Model) -> Sketch<'_> {
        Sketch::draw(&singly(model), Vec::new()).unwrap().0
    }

    proptest! {
        #[test]
        fn a_sketch_is_the_same_however_its_rests_come(model in model()) {
            let (sketch, stand) = Sketch::draw(&singly(&model), Vec::new()).unwrap();
            prop_assert_eq!(stand.hash(), root(&model));
            prop_assert_eq!(stand.leaves(), model.len());
            prop_assert_eq!(Some(stand.first()), model.keys().next().map(Vec::as_slice));
            prop_assert_eq!(Some(stand.last()), model.keys().last().map(Vec::as_slice));
            let coarse = coarsely(&model);
            prop_assert_eq!(sketch.parts().count(), coarse.len(), "none could be larger");
            let drawn = Sketch::draw(&coarse, Vec::new()).unwrap();
            prop_assert_eq!((&sketch, stand), (&drawn.0, drawn.1));
            let shown = model.iter().filter(|(_, (_, look))| *look == Look::Shown);
            let shown: Vec<_> = shown.map(|(key, (of, _))| (key.as_slice(), *of)).collect();
            prop_assert_eq!(sketch.leaves().collect::<Vec<_>>(), shown);
        }

        #[test]
        fn a_sketch_reads_back(model in model()) {
            let sketch = draw(&model);
            let mut bytes = Vec::new();
            sketch.put(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Sketch::read(&mut reader), Ok(sketch));
            prop_assert_eq!(reader.remaining(), 0);
            for end in 0..bytes.len() {
                prop_assert!(Sketch::read(&mut Reader::new(&bytes[..end])).is_err());
            }
        }

        #[test]
        fn an_update_is_the_sketch_of_what_the_leaves_are_then(
            model in model(),
            changes: Vec<(prop::sample::Index, u8)>,
        ) {
            let shown = model.iter().filter(|(_, (_, look))| *look == Look::Shown);
            let shown: Vec<_> = shown.map(|(key, _)| key.clone()).collect();
            prop_assume!(!shown.is_empty());
            let mut now = model.clone();
            let mut written = BTreeMap::new();
            for (at, content) in changes {
                let key = at.get(&shown);
                let _old = now.insert(key.clone(), (digest(content), Look::Shown));
                let _was = written.insert(key.clone(), Some(digest(content)));
            }
            let written: Vec<Written> = written.into_iter().collect();
            let updated = draw(&model).update(&written);
            prop_assert_eq!(updated, Some((draw(&now), root(&now))));
        }

        #[test]
        fn a_run_whose_hash_is_known_is_not_hashed(model in model()) {
            let sketch = draw(&model);
            let known = sketch.shown();
            let drawn = Sketch::draw(&singly(&model), known.clone()).unwrap();
            prop_assert_eq!((&sketch, root(&model)), (&drawn.0, drawn.1.hash()));
            // Each is of leaves shown, and is that of a subtree.
            let leaves: Vec<_> = model.iter().collect();
            for (run, hash) in &known {
                let run = leaves[run.clone()].iter();
                let stand = Stand::over(run.map(|(key, (of, _))| Stand::leaf(key, *of)));
                prop_assert_eq!(stand.map(|stand| stand.hash()), Some(*hash));
            }
            let is_shown = |look: &Look| *look == Look::Shown;
            let shown = leaves.iter().filter(|(_, (_, look))| is_shown(look)).count();
            prop_assert_eq!(known.len(), shown.saturating_sub(1), "a branch between each two");
            // One that is wrong is taken at its word, so it was not made.
            for at in 0..known.len() {
                let mut wrong: Vec<Known> = known.clone();
                wrong[at].1 = digest(0);
                let of = wrong[at].0.clone();
                wrong.retain(|(run, _)| {
                    *run == of || run.start > of.start || run.end < of.end
                });
                let (_, stand) = Sketch::draw(&singly(&model), wrong).unwrap();
                prop_assert_ne!(stand.hash(), root(&model));
            }
        }
    }

    /// Eight keys, of which those at `shown` are.
    fn eight(shown: Range<u8>) -> Model {
        let look = |at| {
            if shown.contains(&at) {
                Look::Shown
            } else {
                Look::Hidden
            }
        };
        let leaf = |at: u8| (vec![at], (digest(at), look(at)));
        (0..8).map(leaf).collect()
    }

    #[test]
    fn it_keeps_only_what_is_beside_the_way_to_a_leaf() {
        let model = eight(2..3);
        let sizes: Vec<usize> = draw(&model).parts().map(|part| part.leaves()).collect();
        assert_eq!(sizes, [2, 1, 1, 4]);
        let none = eight(0..0);
        let whole = draw(&none);
        let parts: Vec<Part<'_>> = whole.parts().collect();
        let (leaves, hash) = (8, root(&none));
        assert_eq!(parts, [Part::Rest { leaves, hash }]);
        assert_eq!(whole.shown(), [], "nothing is shown");
    }

    #[test]
    fn an_update_makes_no_hash_it_has() {
        let model = eight(0..8);
        let mut sketch = draw(&model);
        // The branch between the leaves on the left and those on the right
        // has the wrong hash on the right.
        sketch.seams[5].hash = Some(digest(0));
        let first = [(vec![0], Some(digest(0)))];
        let (_, left) = sketch.update(&first).unwrap();
        assert_ne!(left, root(&model), "the right side was hashed again");
        let last = [(vec![7], Some(digest(7)))];
        let (now, right) = sketch.update(&last).unwrap();
        assert_eq!(right, root(&model), "a branch above what is written");
        assert_eq!(now, draw(&model), "and it has the right hash again");
    }

    #[test]
    fn an_update_of_what_is_not_shown_takes_the_leaves() {
        let model = eight(2..4);
        let sketch = draw(&model);
        let of = |key: u8, held| (vec![key], held);
        assert_eq!(sketch.update(&[of(1, Some(digest(1)))]), None, "hidden");
        assert_eq!(sketch.update(&[of(9, Some(digest(1)))]), None, "not held");
        assert_eq!(sketch.update(&[of(2, None)]), None, "removed");
        let both = [of(2, Some(digest(1))), of(4, Some(digest(1)))];
        assert_eq!(sketch.update(&both), None, "one of them hidden");
    }

    #[test]
    fn parts_of_no_tree_make_no_sketch() {
        let draw = |parts: &[Drawn<'_>]| Sketch::draw(parts, Vec::new()).is_some();
        let (a, b) = (Drawn::Leaf(b"a", digest(1)), Drawn::Leaf(b"b", digest(2)));
        assert!(draw(&[a, b]), "in order");
        assert!(!draw(&[]), "none");
        assert!(!draw(&[b, a]), "out of order");
        assert!(!draw(&[a, a]), "twice");
        let wide = [Stand::leaf(&[0], digest(1)), Stand::leaf(&[2], digest(1))];
        let wide = Drawn::Rest(Stand::over(wide).unwrap());
        assert!(
            !draw(&[wide, Drawn::Leaf(&[3], digest(1))]),
            "belongs in it"
        );
        assert!(draw(&[wide, Drawn::Leaf(&[4], digest(1))]), "beside it");
        assert_eq!(wide.leaves(), 2);
    }

    #[test]
    fn a_sketch_of_nothing_does_not_read() {
        assert!(Sketch::read(&mut Reader::new(&[0])).is_err(), "no parts");
    }
}
