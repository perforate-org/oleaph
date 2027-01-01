//! The shortest ways from vertices to others, looked for from both ends.
//!
//! A [`Shortest`] reads nothing itself. It says which vertices it wants the
//! edges of ([`Shortest::wanted`]), is told them ([`Shortest::found`]), and
//! so on until it wants none. Whoever reads for it can so read what many
//! searches want at once, wherever the graph is.
//!
//! [`Route`] is one search for the vertices of one way, which is all that most
//! want.
//!
//! What a search knows of the graph around a vertex is a tree: every vertex
//! some edges away, by how many. All searches that begin at a vertex grow one
//! tree there, and all that end at a vertex grow one against the edges. Two
//! trees that together reach as far as the way is long meet at a vertex that
//! is in the outermost layer of both. The tree that costs less for each search
//! that it serves grows first, so one that begins at a vertex with few edges
//! around it spares the many edges at the other end.

mod cheapest;
mod held;
pub mod parted;
mod reached;
mod ring;
mod route;
mod tree;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::mem;

pub use self::cheapest::{Cheapest, Cost, Priced, Wanted};
pub use self::held::Held;
pub use self::ring::{Ring, Taking};
pub use self::route::Route;
use self::tree::Tree;

/// Which of the ways that are equally short are wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "either one of them or each")]
pub enum Kept {
    /// One of them, the same each time.
    One,
    /// Each of them.
    All,
}

/// Which way a tree takes edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "an edge has two ends")]
pub enum Side {
    /// As the searches do, from where they begin.
    Begin,
    /// Against that, from where they end.
    End,
}

impl Kept {
    /// How many are wanted, of at most `most`.
    fn of(self, most: usize) -> usize {
        match self {
            Self::One => most.min(1),
            Self::All => most,
        }
    }
}

/// The edges that lead from each vertex, and the vertices at their other ends.
pub type Lead<V, E> = HashMap<V, Vec<(E, V)>>;

/// A way that was looked for: where it begins and ends.
type Ends<V> = (V, V);

/// Several searches for shortest ways, as far as they are.
#[derive(Debug)]
pub struct Shortest<V, E> {
    kept: Kept,
    /// The most edges of a way, if there is an end to that.
    most: Option<usize>,
    trees: BTreeMap<(Side, V), Tree<V, E>>,
    /// The searches that go on, and how long a way there is not between them.
    open: BTreeMap<Ends<V>, usize>,
    /// The trees that are to grow next.
    growing: BTreeSet<(Side, V)>,
    /// The vertices at which the trees of those that are over met.
    met: BTreeMap<Ends<V>, Vec<V>>,
    /// Where searches begin that end anywhere.
    around: BTreeSet<V>,
}

impl<V: Copy + Ord + Hash, E: Copy> Shortest<V, E> {
    /// Searches for ways between `ends`, each from the first of two to the
    /// second, of at most `most` edges.
    #[must_use]
    pub fn new(ends: impl IntoIterator<Item = (V, V)>, kept: Kept, most: Option<usize>) -> Self {
        Self::of(ends.into_iter().collect(), BTreeSet::new(), kept, most)
    }

    /// Searches for ways from each of `starts` to every vertex that one leads
    /// to, of at most `most` edges.
    #[must_use]
    pub fn around(starts: impl IntoIterator<Item = V>, kept: Kept, most: Option<usize>) -> Self {
        Self::of(BTreeSet::new(), starts.into_iter().collect(), kept, most)
    }

    fn of(ends: BTreeSet<Ends<V>>, around: BTreeSet<V>, kept: Kept, most: Option<usize>) -> Self {
        let open: BTreeMap<_, _> = ends.into_iter().map(|ends| (ends, 0)).collect();
        let roots = open
            .keys()
            .flat_map(|(begin, end)| [(Side::Begin, *begin), (Side::End, *end)]);
        let roots = roots.chain(around.iter().map(|start| (Side::Begin, *start)));
        let trees: BTreeMap<_, _> = roots.map(|root| (root, Tree::at(root.1))).collect();
        let mut searches = Self {
            kept,
            most,
            trees,
            open,
            growing: BTreeSet::new(),
            met: BTreeMap::new(),
            around,
        };
        searches.settle();
        searches
    }

    /// The vertices whose edges on `side` are to be known next.
    pub fn wanted(&self, side: Side) -> BTreeSet<V> {
        let growing = self.growing.iter().filter(|(of, _)| *of == side);
        let trees = growing.filter_map(|root| self.trees.get(root));
        trees.flat_map(Tree::frontier).copied().collect()
    }

    /// Whether nothing is wanted any more.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.growing.is_empty()
    }

    /// How much it holds, what is in several trees as often.
    #[must_use]
    pub fn held(&self) -> Held {
        let held = self.trees.values().map(Tree::held);
        held.fold(Held::default(), Held::and)
    }

    /// Goes on with the edges that lead from each vertex that was wanted on
    /// each side, and the vertices at their other ends. Many trees may each
    /// grow by all of these, so after each of them it asks whether what it
    /// holds `fits`.
    ///
    /// # Errors
    ///
    /// What `fits` says. The search is of no use then.
    pub fn found<F>(
        &mut self,
        begin: &Lead<V, E>,
        end: &Lead<V, E>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<(), F> {
        let mut held = self.held();
        for root in mem::take(&mut self.growing) {
            let lead = match root.0 {
                Side::Begin => begin,
                Side::End => end,
            };
            if let Some(tree) = self.trees.get_mut(&root) {
                let before = tree.held();
                tree.grow(self.kept, lead);
                held = held.without(before).and(tree.held());
                fits(held)?;
            }
        }
        self.settle();
        Ok(())
    }

    /// Ends the searches whose trees meet or can grow no more, and says which
    /// trees grow next for the others.
    fn settle(&mut self) {
        let Self {
            trees,
            open,
            met,
            most,
            ..
        } = self;
        open.retain(|(begin, end), short| {
            let (Some(ahead), Some(back)) = (
                trees.get(&(Side::Begin, *begin)),
                trees.get(&(Side::End, *end)),
            ) else {
                return false;
            };
            let reach = ahead.radius().saturating_add(back.radius());
            let reach = most.map_or(reach, |most| reach.min(most));
            let mut meetings = (*short..=reach).map(|length| meeting(ahead, back, length));
            if let Some(vertices) = meetings.find(|vertices| !vertices.is_empty()) {
                let _none = met.insert((*begin, *end), vertices);
                return false;
            }
            *short = reach.saturating_add(1);
            let may_go_on = most.is_none_or(|most| *short <= most);
            may_go_on && !ahead.frontier().is_empty() && !back.frontier().is_empty()
        });
        self.choose();
    }

    /// Has the tree grow that costs less, for each search that goes on: as
    /// many vertices as are to be read, for as many searches as it serves.
    fn choose(&mut self) {
        let mut served: HashMap<(Side, V), usize> = HashMap::new();
        for (begin, end) in self.open.keys() {
            for root in [(Side::Begin, *begin), (Side::End, *end)] {
                let times = served.entry(root).or_default();
                *times = times.saturating_add(1);
            }
        }
        let cost = |root| {
            let frontier = self
                .trees
                .get(&root)
                .map_or(0, |tree| tree.frontier().len());
            (frontier, served.get(&root).copied().unwrap_or_default())
        };
        let cheaper = self.open.keys().map(|(begin, end)| {
            let (begin, end) = ((Side::Begin, *begin), (Side::End, *end));
            let (ahead, back) = (cost(begin), cost(end));
            if ahead.0.saturating_mul(back.1) <= back.0.saturating_mul(ahead.1) {
                begin
            } else {
                end
            }
        });
        let around = self.around.iter().map(|start| (Side::Begin, *start));
        let around = around.filter(|root| {
            self.trees.get(root).is_some_and(|tree| {
                let may_go_on = self.most.is_none_or(|most| tree.radius() < most);
                may_go_on && !tree.frontier().is_empty()
            })
        });
        self.growing = cheaper.chain(around).collect();
    }

    /// The vertices that a way was found to from `start`, one that searches
    /// go around, in order; `start` is among them.
    #[must_use]
    pub fn reached(&self, start: V) -> Vec<V> {
        let tree = self.trees.get(&(Side::Begin, start)).into_iter();
        let mut reached: Vec<_> = tree.flat_map(Tree::vertices).collect();
        reached.sort_unstable();
        reached
    }

    /// The shortest ways from `begin` to `end`, each as its edges in order,
    /// but no more than `most` of them.
    #[must_use]
    pub fn ways(&self, (begin, end): (V, V), most: usize) -> Vec<Vec<E>> {
        let most = self.kept.of(most);
        let Some(ahead) = self.trees.get(&(Side::Begin, begin)) else {
            return Vec::new();
        };
        if self.around.contains(&begin) && ahead.has(end) {
            return ahead.ways(end, most);
        }
        let (Some(met), Some(back)) = (
            self.met.get(&(begin, end)),
            self.trees.get(&(Side::End, end)),
        ) else {
            return Vec::new();
        };
        let ways = met.iter().flat_map(|vertex| {
            let on = back.ways(*vertex, most);
            let ways = ahead.ways(*vertex, most).into_iter();
            ways.flat_map(move |way| on.iter().map(|on| joined(&way, on)).collect::<Vec<_>>())
        });
        ways.take(most).collect()
    }
}

/// `way`, and then `back`, a way to the same vertex, the other way round.
fn joined<E: Copy>(way: &[E], back: &[E]) -> Vec<E> {
    way.iter().chain(back.iter().rev()).copied().collect()
}

/// The vertices halfway on the ways of `length` edges between the roots of two
/// trees that reach so far together, if there is no shorter one.
fn meeting<V: Copy + Ord + Hash, E: Copy>(
    ahead: &Tree<V, E>,
    back: &Tree<V, E>,
    length: usize,
) -> Vec<V> {
    let distance = ahead.radius().min(length);
    let mut layers = [
        ahead.layer(distance),
        back.layer(length.saturating_sub(distance)),
    ];
    // The fewer are looked for among the more.
    layers.sort_by_key(|layer| layer.len());
    let [few, many] = layers;
    let met = few
        .iter()
        .filter(|vertex| many.binary_search(vertex).is_ok());
    met.copied().collect()
}

#[cfg(test)]
mod tests;
