//! Changes to a tree, made together.

use std::fmt;

use super::{Below, Child, Fork, Place, Root};
use crate::merkle::arena::{At, Generation, Nodes};
use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::bunch::{Bunch, Cut};
use crate::merkle::plot::{Bed, Plot};
use crate::merkle::{Digest, empty};

/// A branch on a path, and the side the path takes there.
#[derive(Debug, Clone, Copy)]
struct Step {
    node: At,
    at: Position,
    went: Side,
}

/// Where a [`Batch`] finds a key.
#[derive(Debug, Clone, Copy)]
enum Sought {
    /// In the bunch or the plot its path leads to, or in none.
    Within(At),
    /// Nowhere: it differs first here from the keys its path leads to,
    /// which a branch on the path, or in the plot there, parts from others
    /// further on.
    Apart(Position),
    /// Nowhere, as the tree is empty.
    Empty,
}

/// Changes to a [`Tree`](super::Tree) whose hashes are up to date once it drops: until
/// then the nodes on its path are not hashed again yet.
pub struct Batch<'tree> {
    beds: &'tree mut (dyn Nodes<Bed> + Send),
    forks: &'tree mut (dyn Nodes<Fork> + Send),
    /// The root and its hash.
    root: &'tree mut Root,
    /// How many keys there are.
    len: &'tree mut usize,
    /// The generation it changes nodes in.
    generation: Generation,
    /// The branches from the root to `bed`.
    path: Vec<Step>,
    /// How many nodes from the root, those of `path` and then `bed`, a
    /// write changed, or what is below them: those to hash as the path
    /// leaves them.
    changed: usize,
    /// The bed the path leads to, once it met a key.
    bed: Option<At>,
}

impl<'tree> Batch<'tree> {
    /// Changes to `root`, over `beds` and `forks`, in `generation`.
    pub(super) fn over(
        (beds, forks): (
            &'tree mut (dyn Nodes<Bed> + Send),
            &'tree mut (dyn Nodes<Fork> + Send),
        ),
        (root, len): (&'tree mut Root, &'tree mut usize),
        generation: Generation,
    ) -> Self {
        Self {
            beds,
            forks,
            root,
            len,
            generation,
            path: Vec::new(),
            changed: 0,
            bed: None,
        }
    }

    /// Sets `key`'s digest to `digest`, and gives the one it replaced. A
    /// key in a [plot](Batch::plot) is left as it is.
    pub fn insert(&mut self, key: &[u8], digest: Digest) -> Option<Digest> {
        match self.seek(key) {
            Sought::Within(at) => {
                let held = self.beds.get(at)?.bunch()?;
                match held.find(key) {
                    Ok(leaf) => return self.replace(at, leaf, digest),
                    Err(place) => {
                        let (bunch, cut) = held.with(place, key, digest);
                        self.beds.free(at, self.generation);
                        self.hold(Bed::Bunch(bunch))?;
                        self.part(cut)?;
                    }
                }
            }
            Sought::Apart(at) => {
                self.wedge(at, key, Bed::Bunch(Bunch::one(key, digest)))?;
            }
            Sought::Empty => self.hold(Bed::Bunch(Bunch::one(key, digest)))?,
        }
        *self.len = self.len.saturating_add(1);
        self.touch();
        None
    }

    /// The plot that `key` is in, or would be in.
    pub fn plot(&mut self, key: &[u8]) -> Option<&Plot> {
        let Sought::Within(at) = self.seek(key) else {
            return None;
        };
        self.beds.get(at)?.plot()
    }

    /// Puts `plot` in, where the tree holds no key that belongs in it, and
    /// says whether that was so: a tree that holds one is left as it is.
    #[must_use]
    pub fn plant(&mut self, plot: Plot) -> bool {
        let leaves = plot.stand().leaves();
        let planted = self.place(plot).is_some();
        if planted {
            *self.len = self.len.saturating_add(leaves);
            self.touch();
        }
        planted
    }

    fn place(&mut self, plot: Plot) -> Option<()> {
        let first = plot.stand().first().to_vec();
        match self.seek(&first) {
            Sought::Within(at) => {
                let cut = self.beds.get(at)?.bunch()?.beside(&plot.stand())?;
                self.beds.free(at, self.generation);
                self.hold(Bed::Plot(Box::new(plot)))?;
                self.part(cut)
            }
            Sought::Apart(at) => {
                if plot.stand().top().is_some_and(|top| at >= top) {
                    return None;
                }
                self.wedge(at, &first, Bed::Plot(Box::new(plot)))
            }
            Sought::Empty => self.hold(Bed::Plot(Box::new(plot))),
        }
    }

    /// Has the plot that `key` is in become `plot`, whose leaves are those
    /// it had but for changes to keys in it, and gives the one it was.
    pub fn turn(&mut self, key: &[u8], plot: Plot) -> Option<Plot> {
        let was = self.plot(key)?.clone();
        let (now, then) = (plot.stand().leaves(), was.stand().leaves());
        self.beds.free(self.bed?, self.generation);
        self.hold(Bed::Plot(Box::new(plot)))?;
        *self.len = self.len.saturating_sub(then).saturating_add(now);
        self.touch();
        Some(was)
    }

    /// Takes the plot that `key` is in out, with every leaf of it.
    pub fn uproot(&mut self, key: &[u8]) -> Option<Plot> {
        let was = self.plot(key)?.clone();
        self.beds.free(self.bed?, self.generation);
        *self.len = self.len.saturating_sub(was.stand().leaves());
        self.bed = None;
        self.lift(key);
        self.join();
        Some(was)
    }

    /// Takes every key from `start` on to before `end`, if there is one, and
    /// every plot whose smallest key is there, out.
    pub fn clear(&mut self, start: &[u8], end: Option<&[u8]>) {
        self.leave(0);
        for name in self.names(start, end) {
            if self.uproot(&name).is_none() {
                let _held = self.remove(&name);
            }
        }
    }

    /// The keys it holds from `start` on to before `end`, if there is one,
    /// and for each plot there its smallest key alone.
    fn names(&self, start: &[u8], end: Option<&[u8]>) -> Vec<Vec<u8>> {
        let is_within = |key: &[u8]| key >= start && end.is_none_or(|end| key < end);
        let mut names = Vec::new();
        let mut pending: Vec<_> = self.root.iter().map(|(root, _)| *root).collect();
        while let Some(place) = pending.pop() {
            // One before or after them all holds none of them.
            let ends = self.ends(place);
            let ends = ends.filter(|(_, last)| *last >= start);
            if ends.is_none_or(|(first, _)| end.is_some_and(|end| first >= end)) {
                continue;
            }
            match place {
                Place::Fork(at) => pending.extend(
                    self.forks
                        .get(at)
                        .into_iter()
                        .flat_map(|fork| [fork.right.node.place(), fork.left.node.place()]),
                ),
                Place::Bed(at) => {
                    let bed = self.beds.get(at);
                    let bunch = bed.and_then(Bed::bunch).into_iter().flat_map(Bunch::names);
                    let plot = bed.and_then(Bed::plot).map(|plot| plot.stand().first());
                    let held = bunch.chain(plot).filter(|key| is_within(key));
                    names.extend(held.map(<[u8]>::to_vec));
                }
            }
        }
        names
    }

    /// The smallest and the largest key below `place`.
    fn ends(&self, place: Place) -> Option<(&[u8], &[u8])> {
        let (first, last) = match place {
            Place::Bed(bed) => (bed, bed),
            Place::Fork(at) => {
                let fork = self.forks.get(at)?;
                (fork.left.node.edge(), fork.right.node.edge())
            }
        };
        let first = self.beds.get(first)?.outermost(Side::Left)?;
        Some((first, self.beds.get(last)?.outermost(Side::Right)?))
    }

    /// Puts `bed`, which holds `key`, below a new branch at `at`, where
    /// `key` parts from those its path leads to. The branch goes above the
    /// first one on the path that splits a later bit: every key under that
    /// shares the bits before it.
    fn wedge(&mut self, at: Position, key: &[u8], bed: Bed) -> Option<()> {
        self.rise(at);
        let below = self.hung(self.path.last().copied())?;
        self.hold(bed)?;
        self.branch(at, side(key, at), below)
    }

    /// Sets the digest of a leaf of the bunch the path leads to, and gives
    /// the one it replaced.
    fn replace(&mut self, at: At, leaf: usize, digest: Digest) -> Option<Digest> {
        let now = self.generation;
        let (_, was) = self.beds.change(at, now, (leaf, digest))?;
        self.touch();
        Some(was)
    }

    /// Puts `bed` in the tree, where the path leads.
    fn hold(&mut self, bed: Bed) -> Option<()> {
        self.bed = Some(self.beds.put(bed, self.generation)?);
        Some(())
    }

    /// Hangs the bunches cut from beside the bed the path leads to.
    fn part(&mut self, cut: Vec<Cut<Bunch>>) -> Option<()> {
        for (at, went, bunch) in cut {
            let hash = bunch.hash()?;
            let other = self.beds.put(Bed::Bunch(bunch), self.generation)?;
            self.branch(at, went, (Place::Bed(other), hash))?;
        }
        Some(())
    }

    /// Makes a branch at `at` just above the bed the path leads to, which
    /// is on its side `went`, with `other` on the other side. The bed is
    /// hashed as the path leaves it.
    fn branch(&mut self, at: Position, went: Side, other: (Place, Digest)) -> Option<()> {
        let mine = Child {
            node: Below::Bed(self.bed?),
            hash: empty(),
        };
        let other = Child::of(&*self.forks, went.other(), other)?;
        let (left, right) = match went {
            Side::Left => (mine, other),
            Side::Right => (other, mine),
        };
        let fork = Fork { at, left, right };
        let node = self.forks.put(fork, self.generation)?;
        self.path.push(Step { node, at, went });
        Some(())
    }

    /// Every node on the path is to be hashed again.
    const fn touch(&mut self) {
        self.changed = self.path.len().saturating_add(1);
    }

    /// Takes `key` out, and gives its digest, if it held `key`. A key in a
    /// [plot](Batch::plot) is left as it is.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        let Sought::Within(at) = self.seek(key) else {
            return None;
        };
        let held = self.beds.get(at)?.bunch()?;
        let leaf = held.find(key).ok()?;
        let (removed, left) = (held.digest(leaf)?, held.without(leaf));
        self.beds.free(at, self.generation);
        *self.len = self.len.saturating_sub(1);
        self.bed = None;
        if let Some(left) = left {
            self.hold(Bed::Bunch(left))?;
            self.touch();
        } else {
            self.lift(key);
        }
        self.join();
        Some(removed)
    }

    /// Hangs what is beside the path's end, now that nothing is there, in
    /// place of the branch above both, and goes down there.
    fn lift(&mut self, key: &[u8]) {
        let Some((sibling, _)) = self.beside() else {
            *self.root = None;
            self.changed = 0;
            return;
        };
        self.close(sibling);
        let _any = self.fall(key);
    }

    /// The node on the other side of the last branch on the path, with its
    /// hash, and the side it is on.
    fn beside(&self) -> Option<((Place, Digest), Side)> {
        let parent = self.path.last()?;
        let other = parent.went.other();
        let child = self.forks.get(parent.node)?.child(other);
        Some(((child.node.place(), child.hash), other))
    }

    /// Hangs `node`, with its hash, in place of the last branch on the
    /// path.
    fn close(&mut self, node: (Place, Digest)) {
        if let Some(parent) = self.path.pop() {
            self.forks.free(parent.node, self.generation);
            self.hang(self.path.last().copied(), node);
            self.changed = self.path.len();
        }
    }

    /// Joins the bunch the path leads to with those beside it, as far as
    /// they are small.
    fn join(&mut self) {
        while let Some(joined) = self.joined() {
            let now = self.generation;
            let Some(((Place::Bed(sibling), hash), _)) = self.beside() else {
                return;
            };
            if let Some(mine) = self.bed.take() {
                self.beds.free(mine, now);
            }
            self.close((Place::Bed(sibling), hash));
            self.beds.free(sibling, now);
            if self.hold(Bed::Bunch(joined)).is_none() {
                return;
            }
            self.touch();
        }
    }

    /// The bunch the path leads to and the one beside it as one, if they
    /// are small.
    fn joined(&self) -> Option<Bunch> {
        let ((Place::Bed(sibling), _), on) = self.beside()? else {
            return None;
        };
        let mine = self.beds.get(self.bed?)?.bunch()?;
        let sibling = self.beds.get(sibling)?.bunch()?;
        match on {
            Side::Left => sibling.joined(mine),
            Side::Right => mine.joined(sibling),
        }
    }

    /// Goes to where `key` is, or would be: from where it is now, up only
    /// as far as the keys agree.
    fn seek(&mut self, key: &[u8]) -> Sought {
        if let Some(sought) = self.bed.and_then(|bed| self.compare(key, bed)) {
            let Sought::Apart(at) = sought else {
                return sought;
            };
            // Without a branch where the keys part, `key` is nowhere.
            let Ok(parting) = self.path.binary_search_by(|step| step.at.cmp(&at)) else {
                return sought;
            };
            self.leave(parting.saturating_add(1));
            if let Some(step) = self.path.last_mut() {
                step.went = step.went.other();
            }
        }
        self.fall(key)
            .and_then(|bed| self.compare(key, bed))
            .unwrap_or(Sought::Empty)
    }

    /// Where `key` is, as the keys of `bed`, which the path leads to, tell:
    /// a key that parts from them only after the last branch on the path is
    /// with them, unless they are a plot it does not belong in.
    fn compare(&self, key: &[u8], bed: At) -> Option<Sought> {
        let held = self.beds.get(bed)?;
        let last = self.path.last().map(|step| step.at);
        let apart = |at| {
            held.plot().map_or_else(
                || last.is_some_and(|last| at <= last),
                |plot| !plot.stand().takes(key),
            )
        };
        Some(match split(key, held.outermost(Side::Left)?) {
            Some(at) if apart(at) => Sought::Apart(at),
            Some(_) | None => Sought::Within(bed),
        })
    }

    /// Goes down from where the path ends to the bed `key` leads to.
    fn fall(&mut self, key: &[u8]) -> Option<At> {
        let (mut place, _) = self.hung(self.path.last().copied())?;
        self.bed = loop {
            match place {
                Place::Bed(bed) => break Some(bed),
                Place::Fork(node) => {
                    let fork = self.forks.get(node)?;
                    let (at, went) = (fork.at, side(key, fork.at));
                    self.path.push(Step { node, at, went });
                    place = fork.child(went).node.place();
                }
            }
        };
        self.bed
    }

    /// Goes up past every branch on the path that splits a later bit than
    /// `at`.
    fn rise(&mut self, at: Position) {
        self.leave(self.path.partition_point(|step| step.at <= at));
    }

    /// Leaves the bed, and goes up until `depth` branches are left on
    /// the path: each node it leaves that a write changed is hashed.
    fn leave(&mut self, depth: usize) {
        if let Some(left) = self.bed.take()
            && self.changed > self.path.len()
        {
            self.changed = self.path.len();
            if let Some(hash) = self.beds.get(left).and_then(Bed::hash) {
                self.hang(self.path.last().copied(), (Place::Bed(left), hash));
            }
        }
        while self.changed > depth {
            self.path.truncate(self.changed);
            let Some(left) = self.path.pop() else {
                break;
            };
            self.changed = self.path.len();
            if let Some(hash) = self.forks.get(left.node).map(Fork::hash) {
                let left = Place::Fork(left.node);
                self.hang(self.path.last().copied(), (left, hash));
            }
        }
        self.path.truncate(depth);
    }

    /// Hangs `node`, with its hash, on `parent`'s side, or as the root.
    fn hang(&mut self, parent: Option<Step>, node: (Place, Digest)) {
        let Some(parent) = parent else {
            *self.root = Some(node);
            return;
        };
        if let Some(child) = Child::of(&*self.forks, parent.went, node) {
            let part = (parent.went, child);
            let _was = self.forks.change(parent.node, self.generation, part);
        }
    }

    /// The node on `parent`'s side, or the root, with its hash.
    fn hung(&self, parent: Option<Step>) -> Option<(Place, Digest)> {
        let Some(parent) = parent else {
            return *self.root;
        };
        let child = self.forks.get(parent.node)?.child(parent.went);
        Some((child.node.place(), child.hash))
    }
}

impl fmt::Debug for Batch<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Batch")
            .field("root", &self.root)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.leave(0);
    }
}
