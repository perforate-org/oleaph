//! The numbers that columns give to the rows of their tables.
//!
//! A namespace keeps how many of a [`Sequence`] were taken under a key of
//! its own. Taking some is a transaction by itself, of one round trip, so
//! that no two others wait for each other over a number: those of one that
//! comes to nothing are left out. Whoever goes through what it took takes
//! twice as many the next time, up to what the sequence says, so that most
//! rows need no round trip for it (as Aurora DSQL and `YugabyteDB` do).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_client::{Basis, Direct, Error, Shards, Tries};
use oleaph_gql::{Graph, Listing, Page, Paged, RecordOf, Sequence, Stretch, Uuids};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::NamespaceId;
use oleaph_storage::group::{self, Slot};
use oleaph_storage::{Answer, Script};

use crate::unanswered::Unanswered;

/// The numbers that were taken and nothing has yet.
#[derive(Debug, Default)]
pub(crate) struct Numbers {
    held: Mutex<BTreeMap<(NamespaceId, Sequence), Taken>>,
}

/// Some numbers of a sequence.
#[derive(Debug, Default)]
struct Taken {
    /// Those that nothing has.
    left: Vec<Range<i64>>,
    /// How many were taken the last time.
    last: u32,
}

impl Taken {
    /// The first `count` of those that are left, or as many as there are.
    fn first(&mut self, count: usize) -> Vec<i64> {
        let first: Vec<_> = self.left.iter().cloned().flatten().take(count).collect();
        let mut gone = first.len();
        for range in &mut self.left {
            gone = gone.saturating_sub(range.by_ref().take(gone).count());
        }
        self.left.retain(|range| !range.is_empty());
        first
    }

    /// How many to take when `wanted` are, of which `most` ahead.
    fn next(&mut self, wanted: usize, most: u32) -> i64 {
        let ahead = self.last.saturating_mul(2).clamp(1, most.max(1));
        self.last = ahead;
        i64::try_from(wanted).unwrap_or(i64::MAX).max(ahead.into())
    }
}

impl Numbers {
    /// The next `count` numbers of `sequence`, of `namespace` on `shards`, the least first.
    async fn take<S: Shards>(
        &self,
        (shards, namespace): (&S, NamespaceId),
        sequence: Sequence,
        count: usize,
    ) -> Result<Vec<i64>, Error> {
        let of = (namespace, sequence);
        let (mut taken, by) = self.with(of, |held| {
            let first = held.first(count);
            let wanted = count.saturating_sub(first.len());
            let by = (wanted > 0).then(|| held.next(wanted, sequence.ahead()));
            (first, by)
        });
        let Some(by) = by else {
            taken.sort_unstable();
            return Ok(taken);
        };
        let script = Script::new().add(key(sequence), by);
        let answers = match Direct::new(shards).run(namespace, script).await {
            // Some may be left out, which is as well.
            Err(Error::Uncertain) => return Err(Error::Contended),
            answers => answers?,
        };
        let Some(Answer::Integer(last)) = answers.first() else {
            return Err(Error::Failed(format!("not a number: {answers:?}")));
        };
        let after = last.saturating_add(1);
        let mut new = after.saturating_sub(by)..after;
        taken.extend(new.by_ref().take(count.saturating_sub(taken.len())));
        self.with(of, |held| held.left.push(new));
        // What was left may have been taken after these.
        taken.sort_unstable();
        Ok(taken)
    }

    /// What `work` makes of the numbers of the sequence `of` a namespace.
    fn with<T>(&self, of: (NamespaceId, Sequence), work: impl FnOnce(&mut Taken) -> T) -> T {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        work(held.entry(of).or_default())
    }
}

/// Has the numbers of `sequence`, of `namespace` on `shards`, that are still
/// to come be greater than `number`.
pub(crate) async fn pass<S: Shards>(
    (shards, namespace): (&S, NamespaceId),
    sequence: Sequence,
    number: i64,
) -> Result<(), Unanswered> {
    if number <= 0 {
        return Ok(());
    }
    let mut tries = Tries::default();
    loop {
        let script = Script::new().add(key(sequence), number);
        match Direct::new(shards).run(namespace, script).await {
            Ok(_passed) => return Ok(()),
            // What is passed twice leaves some out.
            Err(error) => tries.again(shards, error.into()).await?,
        }
    }
}

/// The key a namespace keeps under how many of `sequence` were taken.
pub(crate) fn key(sequence: Sequence) -> Vec<u8> {
    let mut name = b"numbers".to_vec();
    name.extend_from_slice(&sequence.name());
    group::reserved(Slot::of(&name), &name)
}

/// A graph that is changed, whose new rows get the next numbers.
#[derive(Debug)]
pub(crate) struct Numbering<'a, 'shards, S> {
    shards: &'shards S,
    basis: &'a Basis<'shards, S>,
    numbers: &'a Numbers,
}

impl<'a, 'shards, S: Shards> Numbering<'a, 'shards, S> {
    /// That of `basis`, on `shards`, which has `numbers` to begin with.
    pub(crate) const fn new(
        shards: &'shards S,
        basis: &'a Basis<'shards, S>,
        numbers: &'a Numbers,
    ) -> Self {
        Self {
            shards,
            basis,
            numbers,
        }
    }
}

impl<S: Shards> Graph for Numbering<'_, '_, S> {
    type Error = Error;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        self.basis.read(asks).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.basis.records(records).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        self.basis.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Error> {
        self.basis.listing(stretches).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
        self.basis.paged(pages).await
    }

    async fn numbers(&self, sequence: Sequence, count: usize) -> Result<Vec<i64>, Error> {
        let of = (self.shards, self.basis.namespace());
        self.numbers.take(of, sequence, count).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        let mut drawn = vec![[0; 16]; count];
        getrandom::fill(drawn.as_flattened_mut())
            .map_err(|error| Error::Failed(error.to_string()))?;
        let since = Duration::from_micros(self.shards.now().micros());
        let mut made: Vec<_> = drawn
            .into_iter()
            .map(|random| match uuids {
                Uuids::Random => Uuid::random(random),
                Uuids::Timely => Uuid::timely(since, random),
            })
            .collect();
        if uuids == Uuids::Timely {
            // Of one moment: the rows get them in their order.
            made.sort_unstable();
        }
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::Taken;

    #[test]
    fn what_was_taken_is_given_once_and_twice_as_much_is_taken_next() {
        let mut taken = Taken::default();
        assert!(taken.first(1).is_empty(), "none was taken");
        let sizes = [1, 1, 9, 1, 1].map(|wanted| taken.next(wanted, 8));
        assert_eq!(sizes, [1, 2, 9, 8, 8]);
        assert_eq!(taken.next(3, 1), 3, "never ahead");
        taken.left = vec![4..6, 9..12];
        assert_eq!(taken.first(3), [4, 5, 9]);
        assert_eq!(taken.first(9), [10, 11], "none twice");
        assert!(taken.left.is_empty());
    }
}
