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
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_client::{Basis, Direct, Error, Shards, Tries};
use oleaph_gql::{
    Catalog, Distance, Graph, Listing, Page, Paged, RecordOf, Sequence, Stretch, Uuids,
};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, Script, group};

use crate::unanswered::Unanswered;

/// The numbers that were taken and nothing has yet.
#[derive(Debug)]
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
    /// None were taken yet.
    pub(crate) const fn none() -> Self {
        Self {
            held: Mutex::new(BTreeMap::new()),
        }
    }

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

/// How many numbers a transaction gave of each sequence that came with it. No
/// one else knows of those before it came to pass, so that it counts by itself,
/// and nothing is left of it when it does not.
#[derive(Debug, Clone, Default)]
pub(crate) struct Counts(BTreeMap<Sequence, i64>);

impl Counts {
    /// What the namespace is to keep of them, once `catalog` is its own.
    pub(crate) fn kept(&self, catalog: &Catalog) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
        let counts = self.0.iter();
        let counts = counts.filter(|(sequence, _)| catalog.has_sequence(&sequence.name()));
        counts.map(|(sequence, count)| (key(*sequence), count.to_string().into_bytes()))
    }
}

/// Where a transaction counts by itself.
#[derive(Debug)]
struct Counting {
    /// What was there before it: the sequences that it did not bring.
    base: Arc<Catalog>,
    counts: Mutex<Counts>,
}

impl Counting {
    /// What `change` makes of how many of `sequence` it gave, if it brought that.
    fn with<T>(&self, sequence: Sequence, change: impl FnOnce(&mut i64) -> T) -> Option<T> {
        if self.base.has_sequence(&sequence.name()) {
            return None;
        }
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        Some(change(counts.0.entry(sequence).or_default()))
    }
}

/// The key a namespace keeps under how many of `sequence` were taken.
pub(crate) fn key(sequence: Sequence) -> Vec<u8> {
    group::numbers(&sequence.name())
}

/// A graph that is changed, whose new rows get the next numbers.
#[derive(Debug)]
pub(crate) struct Numbering<'a, 'shards, S> {
    shards: &'shards S,
    basis: &'a Basis<'shards, S>,
    numbers: &'a Numbers,
    /// Those that others do not know of.
    own: Option<Counting>,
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
            own: None,
        }
    }

    /// It, which goes on from `counts` with the sequences that `base` has not.
    pub(crate) fn counting(self, base: Arc<Catalog>, counts: Counts) -> Self {
        let counts = Mutex::new(counts);
        Self {
            own: Some(Counting { base, counts }),
            ..self
        }
    }

    /// How far it counted by itself.
    pub(crate) fn into_counts(self) -> Counts {
        let counts = self.own.map(|own| own.counts.into_inner());
        counts.map_or_else(Counts::default, |counts| {
            counts.unwrap_or_else(PoisonError::into_inner)
        })
    }

    /// Has the numbers of `sequence` that are still to come be greater than
    /// `number`.
    pub(crate) async fn pass(&self, sequence: Sequence, number: i64) -> Result<(), Unanswered> {
        let own = self.own.as_ref();
        let passed = own.and_then(|own| own.with(sequence, |count| *count = number.max(*count)));
        match passed {
            Some(()) => Ok(()),
            None => pass(self.home(), sequence, number).await,
        }
    }

    /// The namespace, and where it is.
    const fn home(&self) -> (&'shards S, NamespaceId) {
        (self.shards, self.basis.namespace())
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
        let more = i64::try_from(count).unwrap_or(i64::MAX);
        let own = self.own.as_ref().and_then(|own| {
            own.with(sequence, |given| {
                let first = given.saturating_add(1);
                *given = given.saturating_add(more);
                (first..=*given).collect()
            })
        });
        match own {
            Some(numbers) => Ok(numbers),
            None => self.numbers.take(self.home(), sequence, count).await,
        }
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|error| Error::Failed(error.to_string()))?;
        let since = Duration::from_nanos(self.shards.now().nanos());
        Ok(uuids.drawn(&seed, since, count))
    }
}

/// A graph that is only looked at: nothing that would be written to it is
/// kept, so that no number is taken for it.
#[derive(Debug)]
pub(crate) struct Looked<'g, G> {
    graph: &'g G,
}

impl<'g, G> Looked<'g, G> {
    /// `graph`, to look at.
    pub(crate) const fn new(graph: &'g G) -> Self {
        Self { graph }
    }
}

impl<G: Graph + Sync> Graph for Looked<'_, G> {
    type Error = G::Error;

    const DISTANCE: Distance = G::DISTANCE;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, G::Error> {
        self.graph.read(asks).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, G::Error> {
        self.graph.records(records).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, G::Error> {
        self.graph.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, G::Error> {
        self.graph.listing(stretches).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, G::Error> {
        self.graph.paged(pages).await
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
