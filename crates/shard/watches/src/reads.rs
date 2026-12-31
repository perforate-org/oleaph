//! What a question looked at on a shard.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_graph::{Spot, Spots};
use oleaph_storage::{Deadline, Witness};
use parking_lot::Mutex;

use crate::stretch::{Place, Stretch, Until, is_past};

/// How many places and stretches of one kind are kept of a question at most:
/// one that looked at more is taken to have looked at those between too.
const MOST: usize = 4096;

/// How many of them, one after another, become one stretch then.
const TOGETHER: usize = 64;

/// The keys and the spots of the graph that a question looked at on a shard:
/// its answer stands until one of them changes.
#[derive(Debug, Clone, Default)]
pub struct Reads {
    keys: Looked<Box<[u8]>>,
    spots: Looked<Spot>,
}

impl Reads {
    /// Adds that it looked at `key`, whether the shard has it or not.
    pub fn key(&mut self, key: &[u8]) {
        self.keys.place(key.into());
    }

    /// Adds that it looked for the keys from `start` to `end`.
    pub fn keys(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        if let Some(keys) = Stretch::between(start, end) {
            self.keys.stretch(keys);
        }
    }

    /// Adds that it looked at `spots` of the graph.
    pub fn spots(&mut self, spots: &Spots) {
        self.spots.stretch(spots.into());
    }

    pub(crate) const fn looked_keys(&self) -> &Looked<Box<[u8]>> {
        &self.keys
    }

    pub(crate) const fn looked_spots(&self) -> &Looked<Spot> {
        &self.spots
    }

    /// Adds all that `other` looked at.
    pub(crate) fn add(&mut self, other: &Self) {
        self.keys.add(&other.keys);
        self.spots.add(&other.spots);
    }

    /// About how many bytes it takes, in the indexes too.
    pub(crate) fn room(&self) -> usize {
        let count = self.keys.len().saturating_add(self.spots.len());
        let entries = count.saturating_mul(64);
        let size = self.keys.size().saturating_add(self.spots.size());
        entries.saturating_add(size.saturating_mul(2))
    }
}

/// Notes what is read, for a watch of it.
#[derive(Debug, Default)]
pub struct Recorder(Mutex<Recorded>);

/// What was read, and until when it stands though nothing changes.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Recorded {
    /// What was looked at.
    pub reads: Reads,
    /// When the first of what was found goes by itself, if some does.
    pub until: Option<Deadline>,
}

impl Recorded {
    /// Adds what was read for something else, which this is made of.
    pub(crate) fn add(&mut self, reads: &Reads, until: Option<Deadline>) {
        self.reads.add(reads);
        if let Some(until) = until {
            self.expires(until);
        }
    }

    fn expires(&mut self, deadline: Deadline) {
        let first = self.until.map_or(deadline, |until| until.min(deadline));
        self.until = Some(first);
    }
}

impl Recorder {
    /// What was noted: nothing of it is any longer.
    #[must_use]
    pub fn recorded(&self) -> Recorded {
        mem::take(&mut self.0.lock())
    }
}

impl Witness for Recorder {
    fn key(&self, key: &[u8]) {
        self.0.lock().reads.key(key);
    }

    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        self.0.lock().reads.keys(start, end);
    }

    fn spots(&self, spots: Spots) {
        self.0.lock().reads.spots(&spots);
    }

    fn expires(&self, deadline: Deadline) {
        self.0.lock().expires(deadline);
    }
}

/// Notes what is read for each of the results that a call works out, one within
/// another, and for whoever wants to know what all of the call reads.
#[derive(Debug, Default)]
pub(crate) struct Layers {
    whole: Option<Arc<Recorder>>,
    /// What was read for each result so far, the innermost last.
    within: Mutex<Vec<Recorded>>,
}

impl Layers {
    /// Those of a call of which `whole` notes all.
    pub(crate) fn new(whole: Option<Arc<Recorder>>) -> Self {
        Self {
            whole,
            within: Mutex::default(),
        }
    }

    /// Whether what is read now is for no result.
    pub(crate) fn is_outside(&self) -> bool {
        self.within.lock().is_empty()
    }

    /// What is read from now on is for a result within the last.
    pub(crate) fn begin(&self) {
        self.within.lock().push(Recorded::default());
    }

    /// What was read for the last result, which that around it is made of too.
    pub(crate) fn end(&self) -> Recorded {
        let ended = self.within.lock().pop().unwrap_or_default();
        self.found(&ended.reads, ended.until);
        ended
    }

    /// Notes that a result was found that `reads` were made for, and that
    /// stands until `until`.
    pub(crate) fn found(&self, reads: &Reads, until: Option<Deadline>) {
        self.note(|recorded| recorded.add(reads, until));
    }

    fn note(&self, note: impl FnOnce(&mut Recorded)) {
        let mut within = self.within.lock();
        if let Some(last) = within.last_mut() {
            note(last);
        } else if let Some(whole) = &self.whole {
            note(&mut whole.0.lock());
        }
    }
}

impl Witness for Layers {
    fn key(&self, key: &[u8]) {
        self.note(|recorded| recorded.reads.key(key));
    }

    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        self.note(|recorded| recorded.reads.keys(start, end));
    }

    fn spots(&self, spots: Spots) {
        self.note(|recorded| recorded.reads.spots(&spots));
    }

    fn expires(&self, deadline: Deadline) {
        self.note(|recorded| recorded.expires(deadline));
    }
}

/// Where a question looked.
#[derive(Debug)]
pub(crate) enum Look<'reads, P> {
    /// At one place.
    At(&'reads P),
    /// At several, one after another.
    Along(Stretch<P>),
}

/// Places of one kind that a question looked at.
#[derive(Debug, Clone)]
pub(crate) struct Looked<P> {
    /// Those it looked at one by one.
    places: BTreeSet<P>,
    /// The others, by where each starts: none meets or touches another.
    stretches: BTreeMap<P, Until<P>>,
}

impl<P> Default for Looked<P> {
    fn default() -> Self {
        Self {
            places: BTreeSet::new(),
            stretches: BTreeMap::new(),
        }
    }
}

impl<P: Place> Looked<P> {
    fn place(&mut self, place: P) {
        if !self.has(&place) && self.places.insert(place) {
            self.bound();
        }
    }

    fn add(&mut self, other: &Self) {
        for place in &other.places {
            self.place(place.clone());
        }
        for stretch in other.stretches() {
            self.stretch(stretch);
        }
    }

    fn stretch(&mut self, stretch: Stretch<P>) {
        if stretch == Stretch::of(stretch.start().clone()) {
            self.place(stretch.into_parts().0);
        } else {
            self.lay(stretch);
            self.bound();
        }
    }

    /// Whether `place` is in one of the stretches.
    fn has(&self, place: &P) -> bool {
        let last = self.stretches.range(..=place).next_back();
        last.is_some_and(|(_, end)| is_past(end, place))
    }

    /// Adds `stretch`, as one with those it meets or touches.
    fn lay(&mut self, stretch: Stretch<P>) {
        let (mut start, mut end) = stretch.into_parts();
        while let Some((other, until)) = self.last_to(&end)
            && (is_past(until, &start) || *until == Until::Before(start.clone()))
        {
            let other = other.clone();
            if let Some(past) = self.stretches.remove(&other) {
                end = end.max(past);
            }
            start = start.min(other);
        }
        let _none = self.stretches.insert(start, end);
    }

    /// The last stretch that starts by `end`.
    fn last_to(&self, end: &Until<P>) -> Option<(&P, &Until<P>)> {
        match end {
            Until::Before(end) => self.stretches.range(..=end).next_back(),
            Until::Last => self.stretches.last_key_value(),
        }
    }

    /// Makes few of too many.
    fn bound(&mut self) {
        if self.len() <= MOST {
            return;
        }
        let mut all: Vec<Stretch<P>> = self.each().collect();
        all.sort_unstable();
        *self = Self::default();
        for together in all.chunks(TOGETHER) {
            let end = together.iter().map(Stretch::end).max();
            if let Some((first, end)) = together.first().zip(end) {
                self.lay(Stretch::new(first.start().clone(), end.clone()));
            }
        }
    }

    /// How many places and stretches it keeps.
    pub(crate) fn len(&self) -> usize {
        self.places.len().saturating_add(self.stretches.len())
    }

    /// All of it.
    pub(crate) fn looks(&self) -> impl Iterator<Item = Look<'_, P>> {
        let places = self.places.iter().map(Look::At);
        places.chain(self.stretches().map(Look::Along))
    }

    fn stretches(&self) -> impl Iterator<Item = Stretch<P>> {
        self.stretches
            .iter()
            .map(|(start, end)| Stretch::new(start.clone(), end.clone()))
    }

    /// All of it as stretches.
    fn each(&self) -> impl Iterator<Item = Stretch<P>> {
        let places = self.places.iter().cloned().map(Stretch::of);
        places.chain(self.stretches())
    }

    /// Whether `place` is among them.
    pub(crate) fn looks_at(&self, place: &P) -> bool {
        self.places.contains(place) || self.has(place)
    }

    /// Whether some place of `stretch` is among them.
    pub(crate) fn meets(&self, stretch: &Stretch<P>) -> bool {
        self.places
            .range(stretch.start()..)
            .next()
            .is_some_and(|place| stretch.has(place))
            || self.has(stretch.start())
            || self
                .stretches
                .range(stretch.start()..)
                .next()
                .is_some_and(|(start, _)| stretch.has(start))
    }

    fn size(&self) -> usize {
        let places = self.places.iter().map(Place::size);
        let stretches = self.stretches().map(|stretch| stretch.size());
        places.chain(stretches).fold(0, usize::saturating_add)
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use oleaph_storage::{Deadline, End, Span, Witness as _};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{MOST, Reads, Recorder, TOGETHER};
    use crate::stretch::{Stretch, Until};
    use crate::tests::{key, span};

    fn has(span: &Span, key: &[u8]) -> bool {
        span.start() <= key && span.end().is_after(key)
    }

    proptest! {
        #[test]
        fn it_has_the_keys_and_spans_that_were_looked_at(
            keys in vec(key(), 0..5),
            spans in vec(span(), 0..5),
            others in vec(span(), 1..5),
        ) {
            let mut reads = Reads::default();
            for (at, span) in spans.iter().enumerate() {
                reads.keys(Bound::Included(span.start()), span.end().bound());
                keys.get(at).into_iter().for_each(|key| reads.key(key));
            }
            for key in &keys { reads.key(key); }
            // Every key there is of up to four letters.
            let letters = || [None, Some(0_u8), Some(1), Some(2)];
            let all = letters().into_iter().flat_map(|one| {
                letters().into_iter().flat_map(move |two| letters().map(|three| (one, two, three)))
            });
            let all: Vec<Vec<u8>> = all
                .map(|(one, two, three)| one.into_iter().chain(two).chain(three).collect())
                .collect();
            let looked = |key: &[u8]| {
                keys.iter().any(|one| one == key) || spans.iter().any(|span| has(span, key))
            };
            for key in &all {
                let place = key.as_slice().into();
                prop_assert_eq!(reads.keys.looks_at(&place), looked(key), "{:?}", key);
                prop_assert_eq!(reads.keys.meets(&Stretch::of(place)), looked(key), "{:?}", key);
            }
            for other in others {
                if all.iter().any(|key| has(&other, key) && looked(key)) {
                    prop_assert!(reads.keys.meets(&(&other).into()), "{:?}", other);
                }
            }
            let stretches: Vec<_> = reads.keys.stretches().collect();
            for pair in stretches.windows(2) {
                prop_assert!(*pair[0].end() < Until::Before(pair[1].start().clone()), "{:?}", pair);
            }
        }
    }

    #[test]
    fn a_recorder_notes_the_keys_between_two() {
        let recorder = Recorder::default();
        recorder.keys(Bound::Included(b"b"), Bound::Excluded(b"d"));
        let reads = recorder.recorded().reads;
        let looked = [&b"a"[..], b"b", b"c", b"d"].map(|key| reads.keys.looks_at(&key.into()));
        assert_eq!(looked, [false, true, true, false]);
    }

    #[test]
    fn a_recorder_knows_when_the_first_of_what_was_found_goes() {
        let recorder = Recorder::default();
        for end in [7, 5, 6] {
            recorder.expires(Deadline::from_millis(end));
        }
        recorder.key(b"a");
        let all = recorder.recorded();
        assert_eq!(all.until, Some(Deadline::from_millis(5)));
        assert!(all.reads.keys.looks_at(&b"a"[..].into()));
    }

    #[test]
    fn a_question_that_looks_at_much_is_kept_as_few_stretches() {
        let mut reads = Reads::default();
        let key = |at: usize| format!("{at:08}").into_bytes();
        for at in 0..MOST {
            reads.key(&key(at * 2));
        }
        assert_eq!(reads.keys.len(), MOST);
        assert!(!reads.keys.looks_at(&key(1).into()));
        reads.key(&key(MOST * 2));
        assert_eq!(
            reads.keys.len(),
            MOST.div_euclid(TOGETHER) + 1,
            "the last one alone"
        );
        assert!(reads.keys.looks_at(&key(1).into()), "what lies between too");
        assert!((0..=MOST).all(|at| reads.keys.looks_at(&key(at * 2).into())));
        assert!(!reads.keys.looks_at(&key(MOST * 2 + 1).into()));
        let far = Span::new(b"9".to_vec(), End::Unbounded).unwrap();
        reads.keys(Bound::Included(far.start()), far.end().bound());
        assert!(reads.keys.looks_at(&b"99"[..].into()));
        assert!(!reads.keys.looks_at(&b"8"[..].into()));
    }
}
