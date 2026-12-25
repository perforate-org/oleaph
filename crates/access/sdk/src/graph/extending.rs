//! A long list of edges, added a transaction at a time.

use std::ops::Range;

use oleaph_client::Shards;
use oleaph_graph::{EdgeIntent, Refusal, is_named};

use super::Graph;
use crate::error::Unfinished;

impl<S: Shards> Graph<'_, S> {
    /// Adds `edges` in order, many in each transaction, up to the first whose
    /// label goes by a name.
    pub(super) async fn extend(self, edges: &[EdgeIntent]) -> Result<(), Unfinished> {
        let is_named = |edge: &EdgeIntent| is_named(edge.ends().label().id());
        let Some(first) = edges.iter().position(is_named) else {
            return self.extend_by_number(edges).await;
        };
        let before = edges.get(..first).unwrap_or_default();
        self.extend_by_number(before).await?;
        let refused = first..first.saturating_add(1);
        Err(Unfinished::new(refused, Refusal::ReservedLabel.into()))
    }

    async fn extend_by_number(self, edges: &[EdgeIntent]) -> Result<(), Unfinished> {
        let mut portions = Portions::of(edges.len());
        while let Some(portion) = portions.next() {
            let some = edges.get(portion.clone()).into_iter().flatten().copied();
            let made = self
                .direct()
                .change_edges(self.namespace, &some.collect())
                .await;
            let error = match made {
                Ok(Ok(())) => {
                    portions.added(&portion);
                    continue;
                }
                Ok(Err(_)) if portion.len() > 1 => {
                    portions.refused(&portion);
                    continue;
                }
                Ok(Err(refusal)) => refusal.into(),
                Err(error) => error.into(),
            };
            return Err(Unfinished::new(portion, error));
        }
        Ok(())
    }
}

/// Which edges of a list go in the next transaction.
///
/// A graph that refuses some does not say which of them is to blame. They are
/// tried again fewer at a time, so that those before it are added and it is
/// alone in the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Portions {
    /// How many of the first are added.
    added: usize,
    /// How many there are.
    all: usize,
    /// How many go at once at most.
    most: usize,
}

impl Portions {
    /// How many go at once at most: more would keep a shard from its other
    /// work for longer, and take little less for each.
    const MOST: usize = 1 << 14;

    const fn of(all: usize) -> Self {
        Self {
            added: 0,
            all,
            most: Self::MOST,
        }
    }

    /// The places of the edges to add next, if any are left.
    fn next(&self) -> Option<Range<usize>> {
        let end = self.added.saturating_add(self.most).min(self.all);
        let portion = self.added..end;
        (!portion.is_empty()).then_some(portion)
    }

    /// Notes that those of `portion` were added. More may go next, as what
    /// kept others from it may be gone.
    fn added(&mut self, portion: &Range<usize>) {
        self.added = portion.end;
        self.most = self.most.saturating_mul(2).min(Self::MOST);
    }

    /// Notes that one of `portion` was refused, and all of them with it:
    /// half as many go next. Of one alone that is none.
    fn refused(&mut self, portion: &Range<usize>) {
        self.most = portion.len() >> 1;
    }
}

#[cfg(test)]
mod tests {
    use super::Portions;

    /// Adds `all` edges where the one at `bad` is refused: where it stopped,
    /// and in how many transactions.
    fn added(all: usize, bad: Option<usize>) -> (usize, usize) {
        let mut portions = Portions::of(all);
        let mut tried = 0_usize;
        while let Some(portion) = portions.next() {
            tried = tried.saturating_add(1);
            assert!(portion.len() <= Portions::MOST, "{portion:?}");
            if !bad.is_some_and(|bad| portion.contains(&bad)) {
                portions.added(&portion);
            } else if portion.len() > 1 {
                portions.refused(&portion);
            } else {
                break;
            }
        }
        (portions.added, tried)
    }

    #[test]
    fn many_go_at_once() {
        for (all, tries) in [(0, 0), (1, 1), (Portions::MOST, 1), (Portions::MOST + 1, 2)] {
            assert_eq!(added(all, None), (all, tries), "{all}");
        }
    }

    #[test]
    fn the_one_refused_is_found_and_those_before_it_added() {
        let all = 3 * Portions::MOST;
        for bad in [0, 1, 2, 77, Portions::MOST, Portions::MOST + 5, all - 1] {
            let (stopped, tried) = added(all, Some(bad));
            assert_eq!(stopped, bad);
            assert!(tried < 50, "{tried} for {bad}");
        }
    }

    #[test]
    fn more_go_again_once_nothing_is_refused() {
        let mut portions = Portions::of(100);
        portions.refused(&(0..100));
        assert_eq!(portions.next(), Some(0..50));
        portions.refused(&(0..5));
        assert_eq!(portions.next(), Some(0..2));
        portions.added(&(0..2));
        assert_eq!(portions.next(), Some(2..6));
        portions.added(&(2..6));
        assert_eq!(portions.next(), Some(6..14));
        portions.refused(&(6..7));
        assert_eq!(portions.next(), None, "one alone is not tried again");
    }
}
