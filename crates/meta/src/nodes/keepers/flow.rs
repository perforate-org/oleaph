//! The cheapest way to carry as much as possible through a network: a
//! maximum flow of the least cost, by Ford and Fulkerson's successive
//! shortest paths, each found by Bellman and Ford's search.

use std::collections::BTreeSet;

/// A node of a [`Network`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Spot(usize);

/// An edge of a [`Network`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Way(usize);

/// One direction of an edge: where it leads, how much more it carries, and
/// what each unit costs. Its other direction lies beside it, and carries
/// back what it carries.
#[derive(Debug, Clone, Copy)]
struct Half {
    to: usize,
    room: u32,
    cost: i64,
}

/// Nodes, and the edges between them.
#[derive(Debug, Default)]
pub(super) struct Network {
    halves: Vec<Half>,
    /// The halves that leave each node.
    leaving: Vec<Vec<usize>>,
    /// How far each node is from the source, once searched.
    far: Vec<Option<i64>>,
    /// Whether the walk under way came by each node.
    passed: Vec<Passed>,
}

/// Whether a walk came by a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Passed {
    Not,
    Yes,
}

impl Network {
    /// A new node.
    pub(super) fn spot(&mut self) -> Spot {
        let at = self.leaving.len();
        self.leaving.push(Vec::new());
        Spot(at)
    }

    /// A new edge from `from` to `to` that carries `room`, for `cost` a
    /// unit, 0 or more.
    pub(super) fn way(&mut self, (from, to): (Spot, Spot), room: u32, cost: u32) -> Way {
        let at = self.halves.len();
        let cost = i64::from(cost);
        let there = Half {
            to: to.0,
            room,
            cost,
        };
        let back = Half {
            to: from.0,
            room: 0,
            cost: cost.saturating_neg(),
        };
        self.halves.extend([there, back]);
        for (end, half) in [(from, at), (to, at.saturating_add(1))] {
            if let Some(leaving) = self.leaving.get_mut(end.0) {
                leaving.push(half);
            }
        }
        Way(at)
    }

    /// How much `way` carries.
    pub(super) fn carried(&self, way: Way) -> u32 {
        self.halves
            .get(way.0.saturating_add(1))
            .map_or(0, |back| back.room)
    }

    /// Carries as much as possible from `from` to `to` at the least cost:
    /// how much.
    pub(super) fn carry(&mut self, from: Spot, to: Spot) -> u32 {
        let most = self.leaving(from);
        let mut total = 0_u32;
        // Each round carries some, or is the last.
        for _ in 0..most {
            if !self.search(from, to) {
                break;
            }
            let more = self.fill(from, to, most.saturating_sub(total));
            if more == 0 {
                break;
            }
            total = total.saturating_add(more);
        }
        total
    }

    /// How much more the edges that leave `from` have room for.
    fn leaving(&self, from: Spot) -> u32 {
        let halves = self.leaving.get(from.0).into_iter().flatten();
        halves
            .filter_map(|half| self.halves.get(*half))
            .fold(0, |sum, half| half.room.saturating_add(sum))
    }

    /// Carries as much as possible, up to `most`, from `from` to `to` along
    /// paths as short as the shortest: how much.
    fn fill(&mut self, from: Spot, to: Spot, most: u32) -> u32 {
        let mut total = 0_u32;
        // Each path carries some, or is the last.
        for _ in 0..most {
            self.passed = vec![Passed::Not; self.leaving.len()];
            let more = self.walk(from.0, to.0, most.saturating_sub(total));
            if more == 0 {
                break;
            }
            total = total.saturating_add(more);
        }
        total
    }

    /// Finds how far each node is from `from` along edges with room:
    /// whether `to` can be reached.
    fn search(&mut self, from: Spot, to: Spot) -> bool {
        self.far = vec![None; self.leaving.len()];
        if let Some(far) = self.far.get_mut(from.0) {
            *far = Some(0);
        }
        let mut nearer = BTreeSet::from([from.0]);
        // No path that is the shortest passes a node twice.
        for _ in 0..self.leaving.len() {
            let mut next = BTreeSet::new();
            for at in nearer {
                let leaving = self.leaving.get(at).cloned().unwrap_or_default();
                next.extend(leaving.into_iter().filter_map(|half| self.nearer(at, half)));
            }
            nearer = next;
        }
        self.far.get(to.0).is_some_and(Option::is_some)
    }

    /// Where `half` leads from `at`, if it is nearer this way than known.
    fn nearer(&mut self, at: usize, half: usize) -> Option<usize> {
        let (next, cost) = self.farther(at, half)?;
        let far = self.far.get_mut(next)?;
        if far.is_some_and(|known| known <= cost) {
            return None;
        }
        *far = Some(cost);
        Some(next)
    }

    /// Where `half` leads from `at`, and how far that is this way, if it has
    /// room.
    fn farther(&self, at: usize, half: usize) -> Option<(usize, i64)> {
        let far = (*self.far.get(at)?)?;
        let half = self.halves.get(half).filter(|half| half.room > 0)?;
        Some((half.to, far.saturating_add(half.cost)))
    }

    /// Carries up to `most` from `at` to `to` along shortest paths: how
    /// much it did.
    fn walk(&mut self, at: usize, to: usize, most: u32) -> u32 {
        if at == to {
            return most;
        }
        match self.passed.get_mut(at) {
            Some(passed @ Passed::Not) => *passed = Passed::Yes,
            Some(Passed::Yes) | None => return 0,
        }
        let leaving = self.leaving.get(at).cloned().unwrap_or_default();
        let mut carried = 0_u32;
        for half in leaving {
            let shortest = self
                .farther(at, half)
                .filter(|(next, far)| self.far.get(*next) == Some(&Some(*far)));
            let Some((next, _)) = shortest else {
                continue;
            };
            let room = self.halves.get(half).map_or(0, |half| half.room);
            let more = self.walk(next, to, room.min(most.saturating_sub(carried)));
            self.take(half, more);
            carried = carried.saturating_add(more);
            if carried == most {
                break;
            }
        }
        carried
    }

    /// Carries `more` along `half`.
    fn take(&mut self, half: usize, more: u32) {
        if let Some(there) = self.halves.get_mut(half) {
            there.room = there.room.saturating_sub(more);
        }
        if let Some(back) = self.halves.get_mut(half ^ 1) {
            back.room = back.room.saturating_add(more);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Network;

    #[test]
    fn it_carries_all_it_can_the_cheapest_way() {
        let mut net = Network::default();
        let [from, a, b, to] = std::array::from_fn(|_| net.spot());
        let dear = net.way((from, a), 2, 1);
        let cheap = net.way((from, b), 1, 0);
        let across = net.way((b, a), 1, 0);
        let out = net.way((a, to), 2, 0);
        let last = net.way((b, to), 1, 5);
        assert_eq!(net.carry(from, to), 3);
        let carried = [dear, cheap, across, out, last].map(|way| net.carried(way));
        assert_eq!(carried, [2, 1, 0, 2, 1], "it took back what went across");
    }

    #[test]
    fn it_leaves_the_dear_way_when_the_cheap_one_does() {
        let mut net = Network::default();
        let [from, a, b, to] = std::array::from_fn(|_| net.spot());
        let dear = net.way((from, a), 3, 1);
        let cheap = net.way((from, b), 3, 0);
        let _both = [net.way((a, to), 3, 0), net.way((b, to), 2, 0)];
        let _less = net.way((b, a), 1, 0);
        assert_eq!(net.carry(from, to), 5);
        assert_eq!((net.carried(dear), net.carried(cheap)), (2, 3));
        assert_eq!(net.carry(from, to), 0, "no more");
    }
}
