//! How many ways lead where.

use std::collections::HashMap;
use std::hash::Hash;

use super::part::{Along, Like, Seen};

/// Which ways are wanted of those between two vertices, the short before the
/// long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "ways are counted, or their lengths"
)]
pub enum Chosen {
    /// So many ways.
    Ways(usize),
    /// Every way of the first so many lengths.
    Lengths(usize),
}

/// The ways to one place.
#[derive(Debug, Clone, Copy, Default)]
struct Had {
    ways: usize,
    /// Of how many lengths they are, and the last of these.
    lengths: usize,
    last: Option<usize>,
}

impl Had {
    /// Whether another way of `length`, no shorter than these, may be one of those
    /// that are `chosen`.
    fn is_open(self, chosen: Chosen, length: usize) -> bool {
        match chosen {
            Chosen::Ways(most) => self.ways < most,
            Chosen::Lengths(most) => self.lengths < most || self.last == Some(length),
        }
    }
}

/// The ways to one vertex that are as far along the parts and have as much in
/// common as one may serve for another.
type Alike<S> = Vec<(Along<S>, Had)>;

/// The ways to each place.
#[derive(Debug)]
pub(super) struct Tally<V, S: Seen> {
    chosen: Chosen,
    had: HashMap<(V, Like<S>), Alike<S>>,
}

impl<V: Eq + Hash, S: Seen> Tally<V, S> {
    pub(super) fn new(chosen: Chosen) -> Self {
        Self {
            chosen,
            had: HashMap::new(),
        }
    }

    /// Whether another way of `length` that is so far `along` at `vertex`, no
    /// shorter than those that were counted, may be of use: if as many lead there
    /// as are wanted anywhere, each of them goes on wherever this would.
    pub(super) fn is_open(&self, vertex: V, along: &Along<S>, length: usize) -> bool {
        let is_open = |had: Had| had.is_open(self.chosen, length);
        let had = self.had.get(&(vertex, along.like()));
        let mut had = had.into_iter().flatten();
        is_open(Had::default()) && had.all(|(one, had)| is_open(*had) || !one.serves_for(along))
    }

    /// Counts `ways` more of `length` that are so far `along` at `vertex`.
    pub(super) fn add(&mut self, vertex: V, along: &Along<S>, (ways, length): (usize, usize)) {
        let all = self.had.entry((vertex, along.like())).or_default();
        let had = all.iter().position(|(one, _)| one == along);
        let had = had.unwrap_or_else(|| {
            all.push((along.clone(), Had::default()));
            all.len().saturating_sub(1)
        });
        if let Some((_, had)) = all.get_mut(had) {
            let is_new = had.last != Some(length);
            *had = Had {
                ways: had.ways.saturating_add(ways),
                lengths: had.lengths.saturating_add(usize::from(is_new)),
                last: Some(length),
            };
        }
    }

    /// The most ways to one place that it is of use to tell apart.
    pub(super) const fn most(&self) -> usize {
        match self.chosen {
            Chosen::Ways(most) => most,
            Chosen::Lengths(_) => usize::MAX,
        }
    }
}
