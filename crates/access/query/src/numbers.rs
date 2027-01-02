//! The numbers that sequences give, as a rule to the rows of a table.
//!
//! A space keeps how far each [`Sequence`] came under a key of its own.
//! Taking some numbers is a transaction by itself, of one round trip, so
//! that no two others wait for each other over a number: those of one that
//! comes to nothing are left out. Whoever goes through what it took takes
//! twice as many the next time, up to what the sequence says, so that most
//! rows need no round trip for it (as Aurora DSQL and `YugabyteDB` do).
//! What nobody used in a [`WHILE`] is left out, so that a sequence which is
//! set goes on from there everywhere soon after.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_client::{Basis, Direct, Error, Shards, Tries};
use oleaph_gql::{
    Aftermath, Beginning, Catalog, Counted, Distance, Fault, Graph, Heeded, Listing, Notice, Page,
    Paged, Recalled, RecordOf, Resume, Scored, Scoring, Sequence, Stretch, Tallied, Uuids,
};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Answer, Bounds, Deadline, Failure, Script, When, group};

use crate::unanswered::{Broken, Unanswered};

/// How long numbers that were taken are there to be used.
const WHILE: Duration = Duration::from_secs(1);

/// The numbers that were taken and nothing has yet.
#[derive(Debug)]
pub(crate) struct Numbers {
    held: Mutex<BTreeMap<(SpaceId, Sequence), Taken>>,
    /// Until when others may use what they took of a space before a sequence of
    /// it was set.
    apart: Mutex<BTreeMap<SpaceId, Deadline>>,
}

/// Some numbers of a sequence.
#[derive(Debug, Default)]
struct Taken {
    /// Those that nothing has.
    left: VecDeque<i64>,
    /// When they are not to be used any more.
    until: Option<Deadline>,
    /// How many were taken the last time.
    last: u32,
}

impl Taken {
    /// The first `count` of those that are left `now`, or as many as there
    /// are.
    fn first(&mut self, count: usize, now: Deadline) -> Vec<i64> {
        if self.until.is_none_or(|until| until <= now) {
            if !self.left.is_empty() {
                self.last = self.last.wrapping_shr(2);
            }
            self.left.clear();
        }
        let count = count.min(self.left.len());
        self.left.drain(..count).collect()
    }

    /// How many to take when `wanted` are, of which `most` ahead.
    fn next(&mut self, wanted: usize, most: u32) -> usize {
        let ahead = self.last.saturating_mul(2).clamp(1, most.max(1));
        self.last = ahead;
        usize::try_from(ahead).map_or(wanted, |ahead| wanted.max(ahead))
    }

    /// Has `new` be there to be used from `now` on.
    fn keep(&mut self, new: Vec<i64>, now: Deadline) {
        self.left.extend(new);
        self.until = Some(now.after(WHILE));
    }
}

impl Numbers {
    /// None were taken yet.
    pub(crate) const fn none() -> Self {
        Self {
            held: Mutex::new(BTreeMap::new()),
            apart: Mutex::new(BTreeMap::new()),
        }
    }

    /// Whether others may use what they took of `space` before a sequence of it was set by
    /// whoever takes from this. That one is not to hear of numbers from before.
    pub(crate) fn is_apart(&self, space: SpaceId, now: Deadline) -> bool {
        let apart = self.apart.lock().unwrap_or_else(PoisonError::into_inner);
        apart
            .get(&space)
            .is_some_and(|until| !until.since(now).is_zero())
    }

    /// The next `count` numbers of `sequence`, of `space` on `shards`, in
    /// its order.
    async fn take<S: Shards>(
        &self,
        home: (&S, SpaceId),
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, Error> {
        let of = (home.1, sequence);
        let (mut taken, lacking) = self.with(of, |held| {
            let first = held.first(count, home.0.now());
            let lacking = NonZeroUsize::new(count.saturating_sub(first.len()));
            let lacking = lacking.map(NonZeroUsize::get);
            let more = |wanted| (wanted, held.next(wanted, sequence.ahead()));
            (first, lacking.map(more))
        });
        if let Some((wanted, more)) = lacking {
            let mut found = add(home, sequence, more).await?;
            if found == Counted::Spent {
                // There may be as many as are needed, though no more.
                found = add(home, sequence, wanted).await?;
            }
            let mut new = match found {
                Counted::Done(new) => new,
                Counted::Spent => return Ok(Counted::Spent),
                Counted::Gone => return Ok(Counted::Gone),
            };
            let ahead = new.split_off(wanted.min(new.len()));
            taken.extend(new);
            self.with(of, |held| held.keep(ahead, home.0.now()));
        }
        // What was left may have been taken after these.
        taken.sort_unstable();
        if sequence.steps().by().is_negative() {
            taken.reverse();
        }
        Ok(Counted::Done(taken))
    }

    /// Leaves out what is left of `sequence`, of `space`, which was set by `now`.
    fn leave(&self, space: SpaceId, sequence: Sequence, now: Deadline) {
        self.with((space, sequence), |held| held.left.clear());
        let mut apart = self.apart.lock().unwrap_or_else(PoisonError::into_inner);
        let _before = apart.insert(space, now.after(WHILE));
    }

    /// What `work` makes of the numbers of the sequence `of` a space.
    fn with<T>(&self, of: (SpaceId, Sequence), work: impl FnOnce(&mut Taken) -> T) -> T {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        work(held.entry(of).or_default())
    }
}

/// `count` more numbers of `sequence`, of `space` on `shards`.
async fn add<S: Shards>(
    (shards, space): (&S, SpaceId),
    sequence: Sequence,
    count: usize,
) -> Result<Counted<Vec<i64>>, Error> {
    let (least, most) = sequence.bounds();
    let (Some(by), Some(within)) = (sequence.stretch(count), Bounds::new(least, most)) else {
        return Ok(Counted::Spent);
    };
    let mut script = Script::new();
    if sequence.is_kept() {
        // What is no number has all of it fail, where nothing is kept.
        script = script.put(key(sequence), Vec::new(), When::Absent);
    }
    let script = script.add_within(key(sequence), by, within);
    match Direct::new(shards).run(space, script).await {
        Ok(answers) => match answers.last() {
            Some(Answer::Integer(kept)) => Ok(Counted::Done(sequence.given(*kept, count))),
            _ => Err(Error::Failed(format!("not a number: {answers:?}"))),
        },
        Err(Error::Refused(Abort::Failed(failure))) => match failure {
            Failure::OutOfBounds(_) | Failure::Overflow(_) => Ok(Counted::Spent),
            Failure::NotInteger(_) => Ok(Counted::Gone),
            other @ (Failure::Taken(_) | Failure::NotANumber(_) | _) => {
                Err(Error::Refused(Abort::Failed(other)))
            }
        },
        // Some may be left out, which is as well.
        Err(Error::Uncertain) => Err(Error::Contended),
        Err(error) => Err(error),
    }
}

/// How a sequence goes on, whatever it gave so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Onward {
    /// With none up to this one, if it was not past that already.
    Past(i64),
    /// With this one.
    With(i64),
}

/// Has `sequence`, of `space` on `shards`, go on as `onward` says. To be past
/// a number is asked for where none was given yet.
pub(crate) async fn go_on<S: Shards>(
    (shards, space): (&S, SpaceId),
    sequence: Sequence,
    onward: Onward,
) -> Result<(), Unanswered> {
    let script = match onward {
        // What is passed twice leaves some out.
        Onward::Past(number) => match sequence.past(number) {
            Some(more) => Script::new().add(key(sequence), more),
            None => return Ok(()),
        },
        Onward::With(number) => placed(sequence, sequence.kept(number, Resume::With)),
    };
    let mut tries = Tries::default();
    loop {
        match Direct::new(shards).run(space, script.clone()).await {
            Ok(_gone_on) => return Ok(()),
            Err(error) => tries.again(shards, error.into()).await?,
        }
    }
}

/// What has `sequence` go on from what is `kept`.
fn placed(sequence: Sequence, kept: i64) -> Script {
    let when = if sequence.is_kept() {
        When::Present
    } else {
        When::Always
    };
    Script::new().put(key(sequence), kept.to_string(), when)
}

/// Has `sequence`, of `space` on `shards`, go on from what is `kept`.
async fn set<S: Shards>(
    (shards, space): (&S, SpaceId),
    sequence: Sequence,
    kept: i64,
) -> Result<Counted<()>, Error> {
    let script = placed(sequence, kept);
    match Direct::new(shards).run(space, script).await {
        Ok(answers) => Ok(match answers.first() {
            Some(Answer::Value(None)) if sequence.is_kept() => Counted::Gone,
            _ => Counted::Done(()),
        }),
        // It comes to the same when it is set again.
        Err(Error::Uncertain) => Err(Error::Contended),
        Err(error) => Err(error),
    }
}

/// How far a transaction came with each sequence that came with it, or began
/// anew. No one else knows of that before it came to pass, so that it counts
/// by itself, and nothing is left of it when it does not.
#[derive(Debug, Clone, Default)]
pub(crate) struct Counts(BTreeMap<Sequence, i64>);

impl Counts {
    /// What the space is to keep of them, once `catalog` is its own.
    pub(crate) fn kept(&self, catalog: &Catalog) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
        let counts = self.0.iter();
        let is_there = |sequence: &Sequence| catalog.sequence_told(&sequence.name()).is_some();
        let counts = counts.filter(move |(sequence, _)| is_there(sequence));
        counts.map(|(sequence, count)| (key(*sequence), count.to_string().into_bytes()))
    }

    /// Whether it came anywhere with `sequence`.
    pub(crate) fn has(&self, sequence: Sequence) -> bool {
        self.0.contains_key(&sequence)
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
    /// What `change` makes of how far it came with `sequence`, if it counts
    /// that by itself.
    fn with<T>(&self, sequence: Sequence, change: impl FnOnce(&mut i64) -> T) -> Option<T> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let is_known = self.base.sequence_told(&sequence.name()).is_some();
        if is_known && !counts.has(sequence) {
            return None;
        }
        Some(change(counts.0.entry(sequence).or_default()))
    }

    /// Has it count by itself how far it comes with `sequence`, from `kept`.
    fn begin(&self, sequence: Sequence, kept: i64) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let _before = counts.0.insert(sequence, kept);
    }
}

/// The key a space keeps under how far `sequence` came.
pub(crate) fn key(sequence: Sequence) -> Vec<u8> {
    group::numbers(&sequence.name())
}

/// A graph that is changed, whose new rows get the next numbers.
#[derive(Debug)]
pub(crate) struct Numbering<'a, 'shards, S> {
    shards: &'shards S,
    basis: &'a Basis<'shards, S>,
    /// The graph of the basis.
    graph: Tallied<'a, Basis<'shards, S>>,
    numbers: &'a Numbers,
    /// Those that others do not know of.
    own: Option<Counting>,
    /// What whoever asks may ask for again.
    recalled: Mutex<Vec<Recalled>>,
    /// What whoever asks is to tell others.
    notices: Mutex<Vec<Notice>>,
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
            graph: Tallied::new(basis),
            numbers,
            own: None,
            recalled: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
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

    /// How many vertices and edges were read of it.
    pub(crate) fn rows(&self) -> u64 {
        self.graph.rows()
    }

    /// How far it counted by itself.
    pub(crate) fn counts(&self) -> Counts {
        let counts = self.own.as_ref().map(|own| {
            let counts = own.counts.lock().unwrap_or_else(PoisonError::into_inner);
            counts.clone()
        });
        counts.unwrap_or_default()
    }

    /// As [`Self::counts`], once it counts no more.
    pub(crate) fn into_counts(self) -> Counts {
        let counts = self.own.map(|own| own.counts.into_inner());
        counts.map_or_else(Counts::default, |counts| {
            counts.unwrap_or_else(PoisonError::into_inner)
        })
    }

    /// What came of it since this was asked before: the last number of each
    /// sequence that was given, or that it was set to, and the notices.
    pub(crate) fn aftermath(&self) -> Aftermath {
        Aftermath::new(taken(&self.recalled), taken(&self.notices))
    }

    /// Has whoever asks know of `recalled`.
    fn recall(&self, recalled: Recalled) {
        let mut all = self.recalled.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(recalled);
    }

    /// Leaves out the numbers of the sequences of `counts` that were taken
    /// before they began anew.
    pub(crate) fn leave(&self, counts: &Counts) {
        for sequence in counts.0.keys() {
            self.numbers
                .leave(self.basis.space(), *sequence, self.shards.now());
        }
    }

    /// Has `sequence` go on as `onward` says: for the transaction, and for all
    /// others once it came to pass, where it counts by itself or is to begin
    /// anew.
    pub(crate) async fn go_on(&self, sequence: Sequence, onward: Onward) -> Result<(), Unanswered> {
        let gone_on = self.own.as_ref().and_then(|own| match onward {
            Onward::Past(number) => own.with(sequence, |kept| {
                let both = [Some(*kept), sequence.past(number)];
                *kept = sequence
                    .last_of(both.into_iter().flatten())
                    .unwrap_or(*kept);
            }),
            Onward::With(number) => {
                let kept = sequence.kept(number, Resume::With);
                own.begin(sequence, kept);
                Some(())
            }
        });
        match gone_on {
            Some(()) => Ok(()),
            None => go_on(self.home(), sequence, onward).await,
        }
    }

    /// Has the second sequence, which nobody else knows of, go on from where the
    /// first came to: from what `onto` makes of how much was kept of that.
    pub(crate) async fn hand_on(
        &self,
        [before, now]: [Sequence; 2],
        onto: impl Fn(i64) -> Result<i64, Fault>,
    ) -> Result<(), Unanswered> {
        let kept = self.reached(before).await.map_err(Broken::Unread)?;
        let kept = onto(kept.unwrap_or_default()).map_err(Broken::Fault)?;
        if let Some(own) = &self.own {
            own.begin(now, kept);
        }
        Ok(())
    }

    /// The space, and where it is.
    pub(crate) const fn home(&self) -> (&'shards S, SpaceId) {
        (self.shards, self.basis.space())
    }
}

/// All of `kept`, which is empty from then on.
fn taken<T>(kept: &Mutex<Vec<T>>) -> Vec<T> {
    std::mem::take(&mut *kept.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The next `count` numbers of `sequence`, of which `kept` are given.
fn counted(sequence: Sequence, kept: &mut i64, count: usize) -> Counted<Vec<i64>> {
    let Some(next) = sequence.after(*kept, count) else {
        return Counted::Spent;
    };
    *kept = next;
    Counted::Done(sequence.given(next, count))
}

impl<S: Shards> Graph for Numbering<'_, '_, S> {
    type Error = Error;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        self.graph.read(asks).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.graph.records(records).await
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Error> {
        self.graph.records_within(records, most).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        self.graph.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Error> {
        self.graph.listing(stretches).await
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, Error> {
        self.graph.beginnings(beginnings).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
        self.graph.paged(pages).await
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Error> {
        self.graph.scored(scorings).await
    }

    async fn numbers(&self, sequence: Sequence, count: usize) -> Result<Counted<Vec<i64>>, Error> {
        let own = self.own.as_ref();
        let own = own.and_then(|own| own.with(sequence, |kept| counted(sequence, kept, count)));
        let given = match own {
            Some(given) => given,
            None => self.numbers.take(self.home(), sequence, count).await?,
        };
        if let Counted::Done(numbers) = &given
            && let Some(last) = numbers.last()
        {
            self.recall(Recalled::given(&sequence, *last));
        }
        Ok(given)
    }

    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, Error> {
        let own = self.own.as_ref();
        match own.and_then(|own| own.with(sequence, |kept| *kept)) {
            Some(kept) => Ok(Some(kept)),
            None => self.basis.reached(sequence).await,
        }
    }

    async fn resume(
        &self,
        sequence: Sequence,
        number: i64,
        resume: Resume,
    ) -> Result<Counted<()>, Error> {
        let kept = sequence.kept(number, resume);
        let own = self.own.as_ref();
        let own = own.and_then(|own| own.with(sequence, |count| *count = kept));
        let done = if own.is_some() {
            Counted::Done(())
        } else {
            let done = set(self.home(), sequence, kept).await?;
            self.numbers
                .leave(self.basis.space(), sequence, self.shards.now());
            done
        };
        if resume == Resume::After && done == Counted::Done(()) {
            self.recall(Recalled::set(&sequence, number));
        }
        Ok(done)
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        self.graph.uuids(uuids, count)
    }

    fn notify(&self, notices: Vec<Notice>) -> Heeded {
        let mut all = self.notices.lock().unwrap_or_else(PoisonError::into_inner);
        all.extend(notices);
        Heeded::Whoever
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

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, G::Error> {
        self.graph.records_within(records, most).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, G::Error> {
        self.graph.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, G::Error> {
        self.graph.listing(stretches).await
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, G::Error> {
        self.graph.beginnings(beginnings).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, G::Error> {
        self.graph.paged(pages).await
    }

    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, G::Error> {
        self.graph.reached(sequence).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, G::Error> {
        self.graph.uuids(uuids, count)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::SpaceId;
    use oleaph_storage::Deadline;

    use super::{Numbers, Taken, WHILE};

    #[test]
    fn numbers_are_apart_for_as_long_as_others_may_use_what_was_taken_before() {
        let (numbers, now) = (Numbers::none(), Deadline::from_millis(1_000));
        assert!(!numbers.is_apart(SpaceId::DEFAULT, now), "none was set");
        let until = now.after(WHILE);
        let before = numbers
            .apart
            .lock()
            .unwrap()
            .insert(SpaceId::DEFAULT, until);
        assert_eq!(before, None);
        assert!(numbers.is_apart(SpaceId::DEFAULT, now));
        assert!(!numbers.is_apart(SpaceId::DEFAULT, until));
    }

    #[test]
    fn what_was_taken_is_given_once_and_twice_as_much_is_taken_next() {
        let now = Deadline::from_millis(1_000);
        let mut taken = Taken::default();
        assert!(taken.first(1, now).is_empty(), "none was taken");
        let sizes = [1, 1, 9, 1, 1].map(|wanted| taken.next(wanted, 8));
        assert_eq!(sizes, [1, 2, 9, 8, 8]);
        assert_eq!(taken.next(3, 1), 3, "never ahead");
        taken.keep(vec![4, 5], now);
        taken.keep(vec![9, 10, 11], now);
        assert_eq!(taken.first(3, now), [4, 5, 9]);
        assert_eq!(taken.first(9, now), [10, 11], "none twice");
    }

    #[test]
    fn what_is_left_is_left_out_after_a_while_and_less_is_taken_next() {
        let now = Deadline::from_millis(1_000);
        let mut taken = Taken::default();
        let sizes = [1, 1, 1, 1].map(|wanted| taken.next(wanted, 1024));
        assert_eq!(sizes, [1, 2, 4, 8]);
        taken.keep(vec![7, 8], now);
        let soon = now.after(WHILE.saturating_sub(Duration::from_nanos(1)));
        assert_eq!(taken.first(1, soon), [7]);
        assert!(taken.first(1, now.after(WHILE)).is_empty());
        assert_eq!(taken.next(1, 1024), 4);
        assert!(taken.first(1, now.after(WHILE)).is_empty());
        assert_eq!(taken.next(1, 1024), 8, "all of them were used");
    }
}
