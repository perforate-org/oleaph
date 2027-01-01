//! What keys weigh, stretch by stretch: so that a state finds its middle
//! and parts there without reading its keys.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_cow::{CowMap, Pack, Parts, Weigh, Weight};

use crate::command::app::AppName;
use crate::state::medium::{Areas, Record, area};
use crate::state::{History, Versions};

/// How many bytes the keys of a stretch weigh at most, unless it is of one
/// key. Whoever asks for more than whole stretches reads one: a longer one
/// takes longer to read, and shorter ones are more to keep.
pub(in crate::state) const MOST: u64 = 2 << 20;

/// What some keys weigh, and the bytes that count against each app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::state) struct Tally {
    weight: Weight,
    areas: Areas,
}

impl Tally {
    /// That of `key` alone, which holds `versions`: nothing if there are
    /// none.
    pub(in crate::state) fn of(key: &[u8], versions: &Versions) -> Self {
        if versions.count() == 0 {
            return Self::default();
        }
        let history = History::from(versions);
        Self {
            weight: versions.weight(key),
            areas: area(key, &history).into_iter().collect(),
        }
    }

    /// That of one key which counts `charge` against an app, and weighs as
    /// many bytes: nothing if it counts none.
    pub(in crate::state) fn charged(charge: Option<(AppName, u64)>) -> Self {
        charge.map_or_else(Self::default, |(app, bytes)| Self {
            weight: Weight::new(1, bytes),
            areas: Areas::from([(app, bytes)]),
        })
    }

    /// Both together.
    fn add(&mut self, other: &Self) {
        self.weight = self.weight.plus(other.weight);
        for (app, bytes) in &other.areas {
            let held = self.areas.entry(app.clone()).or_default();
            *held = held.saturating_add(*bytes);
        }
    }

    /// This without `other`, a part of it.
    fn take(&mut self, other: &Self) {
        self.weight = self.weight.minus(other.weight);
        for (app, bytes) in &other.areas {
            if let Some(held) = self.areas.get_mut(app) {
                *held = held.saturating_sub(*bytes);
            }
        }
        self.areas.retain(|_, held| *held > 0);
    }

    /// Writes `weight [u64; 3] | apps u32 | (app | bytes u64)*`.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        for part in self.weight.parts() {
            out.write_all(&part.to_le_bytes())?;
        }
        put_count(out, self.areas.len())?;
        self.areas.iter().try_for_each(|(app, bytes)| {
            let mut name = Vec::new();
            app.encode(&mut name).map_err(io::Error::other)?;
            out.write_all(&name)?;
            out.write_all(&bytes.to_le_bytes())
        })
    }

    /// Reads what [`Tally::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let weight = Weight::from([reader.read()?, reader.read()?, reader.read()?]);
        let areas = (0..reader.read::<u32>()?)
            .map(|_| Ok((AppName::decode(reader)?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self { weight, areas })
    }
}

/// Writes `count` as a `u32`.
fn put_count(out: &mut dyn Write, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}

impl Weigh for Tally {
    fn weight(&self, _start: &[u8]) -> Weight {
        self.weight
    }
}

/// Never packed: it is kept apart, and shared with clones.
impl Pack for Tally {
    fn pack(&self) -> Option<Parts<'_>> {
        None
    }

    fn unpack(_parts: Parts<'_>) -> Self {
        Self::default()
    }

    fn weight_of(_parts: Parts<'_>, _start: &[u8]) -> Weight {
        Weight::ZERO
    }
}

/// What a key was that changed, and what it is.
#[derive(Debug, Clone, Default)]
struct Shift {
    was: Tally,
    now: Tally,
}

/// Where a change to a key counts.
#[derive(Debug, Clone)]
enum Counting {
    /// In its stretch.
    Here,
    /// Beside, by the first key of its stretch: others count changes to the
    /// same one, until they [join](Tallies::join).
    Beside(BTreeMap<Vec<u8>, Shift>),
    /// In its stretch, of which no other has a key. One that starts where
    /// the lane does may be of none, until it [joins](Tallies::join).
    Apart,
}

/// The tally of each stretch of keys, side by side: each ends where the
/// next starts.
///
/// A clone shares them, at the cost of a reference count.
#[derive(Debug, Clone)]
pub(in crate::state) struct Tallies {
    /// By the first key each is of. None is of no keys.
    each: CowMap<Tally>,
    counting: Counting,
    /// How many bytes the keys of one weigh at most.
    most: u64,
}

impl Default for Tallies {
    fn default() -> Self {
        Self {
            each: CowMap::default(),
            counting: Counting::Here,
            most: MOST,
        }
    }
}

/// A stretch that is to become two: the keys it is of, and what they weigh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::state) struct Crowded {
    start: Vec<u8>,
    bytes: u64,
}

impl Crowded {
    /// The first of its keys.
    pub(in crate::state) fn start(&self) -> &[u8] {
        &self.start
    }
}

impl Tallies {
    /// Those of the keys `held`, in order, each with its own: of stretches
    /// that weigh about half of `most`, and at most that from now on.
    ///
    /// # Errors
    ///
    /// The first error among them.
    pub(in crate::state) fn of<K: AsRef<[u8]>, E>(
        held: impl Iterator<Item = Result<(K, Tally), E>>,
        most: u64,
    ) -> Result<Self, E> {
        let mut each = CowMap::<Tally>::default();
        let mut start: Option<K> = None;
        let mut bytes = 0_u64;
        for key in held {
            let (key, tally) = key?;
            bytes = bytes.saturating_add(tally.weight.bytes());
            if bytes > most.div_euclid(2) {
                bytes = tally.weight.bytes();
                start = None;
            }
            let start = start.get_or_insert(key);
            each.update(start.as_ref(), |stretch| stretch.add(&tally));
        }
        Ok(Self {
            each,
            counting: Counting::Here,
            most,
        })
    }

    /// The same, where each is to weigh at most `most` bytes from now on.
    pub(in crate::state) fn of_at_most(self, most: u64) -> Self {
        Self { most, ..self }
    }

    /// How many bytes each is to weigh at most.
    pub(in crate::state) const fn most(&self) -> u64 {
        self.most
    }

    /// Takes in those of keys that are all after its own.
    pub(in crate::state) fn append(&mut self, next: Self) {
        self.follow(next.each);
    }

    /// The first key of each stretch, and what its keys weigh.
    #[cfg(test)]
    pub(in crate::state) fn stretches(&self) -> Vec<(Vec<u8>, Weight)> {
        let each = self.each.range(Bound::Unbounded, Bound::Unbounded);
        each.map(|(start, tally)| (start.to_vec(), tally.whole().weight))
            .collect()
    }

    /// What all the keys weigh.
    pub(in crate::state) fn weight(&self) -> Weight {
        self.each.weigh(Bound::Unbounded, Bound::Unbounded)
    }

    /// The bytes of all the keys that count against each app.
    pub(in crate::state) fn areas(&self) -> Areas {
        let mut all = Tally::default();
        for (_, tally) in self.each.range(Bound::Unbounded, Bound::Unbounded) {
            all.add(&tally.whole());
        }
        all.areas
    }

    /// The first key of the stretch that `key` is in.
    fn stretch(&self, key: &[u8]) -> Vec<u8> {
        let up_to = (Bound::Unbounded, Bound::Included(key));
        let mut before = self.each.walk(Order::Descending, up_to.0, up_to.1);
        before
            .next()
            .map(|(start, _)| start.to_vec())
            .unwrap_or_default()
    }

    /// The first key of the stretch after that of `start`, if there is one.
    pub(in crate::state) fn after(&self, start: &[u8]) -> Option<Vec<u8>> {
        let mut after = self.each.range(Bound::Excluded(start), Bound::Unbounded);
        after.next().map(|(next, _)| next.to_vec())
    }

    /// Counts that `key` was `was` and is `now`: the stretch it is in, if
    /// that is to become two.
    pub(in crate::state) fn shift(
        &mut self,
        key: &[u8],
        was: Tally,
        now: Tally,
    ) -> Option<Crowded> {
        if was == now {
            return None;
        }
        let start = self.stretch(key);
        if let Counting::Beside(shifts) = &mut self.counting {
            let shift = shifts.entry(start).or_default();
            shift.was.add(&was);
            shift.now.add(&now);
            return None;
        }
        self.count(start, &Shift { was, now })
    }

    /// Counts `shift` in the stretch from `start` on.
    fn count(&mut self, start: Vec<u8>, shift: &Shift) -> Option<Crowded> {
        let mut weight = Weight::ZERO;
        self.each.update(&start, |tally| {
            tally.add(&shift.now);
            tally.take(&shift.was);
            weight = tally.weight;
        });
        if weight.keys() == 0 && !matches!(self.counting, Counting::Apart) {
            // Its keys, if any come, are of the one before.
            let _none = self.each.remove(&start);
        }
        let bytes = weight.bytes();
        (bytes > self.most && weight.keys() > 1).then_some(Crowded { start, bytes })
    }

    /// Has the lanes it is [parted](Tallies::part) into next each have
    /// stretches of their own, which it makes two of as it goes: one is to
    /// be [cut](Tallies::cut) at each place it is parted at first.
    pub(in crate::state) fn apart(&mut self) {
        self.counting = Counting::Apart;
    }

    /// What each lane counts by, parted before each of `cuts`, to
    /// [join](Tallies::join) once they are done.
    pub(in crate::state) fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let most = self.most;
        let lane = |each, counting| Self {
            each,
            counting,
            most,
        };
        if matches!(self.counting, Counting::Apart) {
            self.counting = Counting::Here;
            let lanes = self.each.part(cuts).into_iter();
            return lanes.map(|each| lane(each, Counting::Apart)).collect();
        }
        let beside = lane(self.each.clone(), Counting::Beside(BTreeMap::new()));
        vec![beside; cuts.len().saturating_add(1)]
    }

    /// Takes in what the next of the lanes, in their order, counted: the
    /// stretches that are to become two.
    pub(in crate::state) fn join(&mut self, lane: Self) -> Vec<Crowded> {
        match lane.counting {
            Counting::Here => Vec::new(),
            Counting::Beside(shifts) => {
                let shifts = shifts.into_iter();
                shifts
                    .filter_map(|(start, shift)| self.count(start, &shift))
                    .collect()
            }
            Counting::Apart => {
                self.follow(lane.each);
                Vec::new()
            }
        }
    }

    /// Takes in the stretches `next`, all after its own.
    fn follow(&mut self, mut next: CowMap<Tally>) {
        next.retain(|_, tally| tally.weight.keys() > 0);
        // They were cut where the lane starts: the two are one again, if
        // that is of no more than half of what one may weigh.
        let last = self.last();
        let first = next.range(Bound::Unbounded, Bound::Unbounded).next();
        let first = first.map(|(start, tally)| (start.to_vec(), tally.whole().into_owned()));
        if let Some(((last, weight), (first, tally))) = last.zip(first)
            && weight.plus(tally.weight).bytes() <= self.most.div_euclid(2)
        {
            let _taken = next.remove(&first);
            self.each.update(&last, |stretch| stretch.add(&tally));
        }
        self.each.join(next);
    }

    /// The first key of the last stretch, and what it weighs.
    fn last(&self) -> Option<(Vec<u8>, Weight)> {
        let all = (Bound::Unbounded, Bound::Unbounded);
        let (start, tally) = self.each.walk(Order::Descending, all.0, all.1).next()?;
        Some((start.to_vec(), tally.whole().weight))
    }

    /// Has a stretch start at the cut `(at, before)`.
    pub(in crate::state) fn cut(&mut self, (at, before): Cut) {
        let start = self.stretch(&at);
        if start == at {
            return;
        }
        let is_apart = matches!(self.counting, Counting::Apart);
        let is_none = before.weight.keys() == 0 && !is_apart;
        let mut rest = Tally::default();
        self.each.update(&start, |tally| {
            rest = std::mem::take(tally);
            rest.take(&before);
            *tally = before;
        });
        if is_none {
            let _none = self.each.remove(&start);
        }
        if rest.weight.keys() > 0 || is_apart {
            self.each.update(&at, |tally| *tally = rest);
        }
    }

    /// The first key of the stretch that `at` is within, unless one starts
    /// there.
    pub(in crate::state) fn within(&self, at: &[u8]) -> Option<Vec<u8>> {
        Some(self.stretch(at)).filter(|start| start != at)
    }

    /// Hands on the stretches from `at` on, where one starts.
    pub(in crate::state) fn split_off(&mut self, at: &[u8]) -> Self {
        Self {
            each: self.each.split_off(at),
            counting: Counting::Here,
            most: self.most,
        }
    }

    /// The first key of the stretch in which the keys up to there come to
    /// `bytes`, and how many those before it come to: `None` if all come to
    /// less.
    pub(in crate::state) fn reaching(&self, bytes: u64) -> Option<(Vec<u8>, u64)> {
        let start = self.each.reaching(bytes.saturating_sub(1))?;
        let before = self.each.weigh(Bound::Unbounded, Bound::Excluded(start));
        Some((start.to_vec(), before.bytes()))
    }

    /// Writes `stretches u32 | (first key | tally)*`.
    pub(in crate::state) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        // Each weighs many keys, so the map does not know how many it holds.
        let all = || self.each.range(Bound::Unbounded, Bound::Unbounded);
        put_count(out, all().count())?;
        let mut each = all();
        each.try_for_each(|(start, tally)| {
            put_bytes(out, start)?;
            tally.whole().encode(out)
        })
    }

    /// Reads what [`Tallies::encode`] wrote.
    pub(in crate::state) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut each = CowMap::default();
        for _ in 0..reader.read::<u32>()? {
            let start = reader.bytes()?;
            let held = Tally::decode(reader)?;
            each.update(start, |tally| *tally = held);
        }
        Ok(Self {
            each,
            ..Self::default()
        })
    }
}

/// The same stretches, that come to the same.
impl PartialEq for Tallies {
    fn eq(&self, other: &Self) -> bool {
        let all = |tallies: &Self| {
            let each = tallies.each.range(Bound::Unbounded, Bound::Unbounded);
            each.map(|(start, tally)| (start.to_vec(), tally.whole().into_owned()))
                .collect::<Vec<_>>()
        };
        all(self) == all(other)
    }
}

impl Eq for Tallies {}

/// Where to cut a stretch: the first key after that, and what its keys before
/// come to.
pub(in crate::state) type Cut = (Vec<u8>, Tally);

/// What to cut a stretch at.
#[derive(Debug)]
pub(in crate::state) enum Cutting<'c> {
    /// The middle of its bytes, unless it is of one key.
    Middle(&'c Crowded),
    /// This key: to go by the keys before it alone.
    Key(&'c [u8]),
}

impl Cutting<'_> {
    /// Where that is in a stretch of `keys`, in order, each of which weighs
    /// what `weigh` tells, if it is there.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(in crate::state) fn of<'k, E>(
        &self,
        keys: impl Iterator<Item = Result<Record<'k>, E>>,
        weigh: impl Fn(&[u8], History<'k>) -> Tally,
    ) -> Result<Option<Cut>, E> {
        let most = match self {
            Self::Middle(crowded) => crowded.bytes.div_euclid(2),
            Self::Key(_) => u64::MAX,
        };
        let mut before = Tally::default();
        for record in keys {
            let (key, versions) = record?;
            let next = weigh(&key, versions);
            let with = before.weight.plus(next.weight);
            if before.weight.keys() > 0 && with.bytes() > most {
                return Ok(Some((key.into_owned(), before)));
            }
            before.add(&next);
        }
        Ok(match self {
            Self::Middle(_) => None,
            Self::Key(at) => Some((at.to_vec(), before)),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{Crowded, Cutting, MOST, Tallies, Tally};
    use crate::state::medium::Sure as _;
    use crate::state::{History, Version, Versions};

    /// What a key of one byte weighs that holds `len` bytes.
    fn tally(key: u8, len: usize) -> Tally {
        Tally::of(&[key], &held(len))
    }

    fn held(len: usize) -> Versions {
        Versions::once(Version::new(1), &vec![7; len])
    }

    /// The first key of each stretch.
    fn starts(tallies: &Tallies) -> Vec<Vec<u8>> {
        let each = tallies.stretches().into_iter();
        each.map(|(start, _)| start).collect()
    }

    #[test]
    fn keys_go_into_stretches_of_half_of_what_one_may_weigh() {
        let least = tally(0, 0).weight.bytes();
        let quarter = MOST.div_euclid(4);
        let len = usize::try_from(quarter.saturating_sub(least)).unwrap();
        assert_eq!(tally(0, len).weight.bytes(), quarter, "two are just half");
        let keys: Vec<[u8; 1]> = (0..5).map(|key| [key]).collect();
        let all = keys.iter().map(|key| Ok((key, Tally::of(key, &held(len)))));
        let mut tallies = Tallies::of(all, MOST).sure();
        assert_eq!(starts(&tallies), [[0], [2], [4]], "two of them in each");
        let whole: u64 = (0..5).map(|key| tally(key, len).weight.bytes()).sum();
        assert_eq!(tallies.weight().bytes(), whole);
        assert_eq!(tallies.after(&[0]), Some(vec![2]));
        assert_eq!(tallies.after(&[2]), Some(vec![4]));
        assert_eq!(tallies.after(&[4]), None);
        let two = quarter.saturating_mul(2);
        assert_eq!(tallies.reaching(two), Some((vec![0], 0)));
        let more = two.saturating_add(1);
        assert_eq!(tallies.reaching(more), Some((vec![2], two)));
        assert_eq!(tallies.reaching(whole.saturating_add(1)), None);
        let _none = tallies.shift(&[4], tally(4, len), Tally::default());
        assert_eq!(starts(&tallies), [[0], [2]], "one of no key goes");
    }

    #[test]
    fn tallies_are_the_same_only_stretch_by_stretch() {
        let of = |keys: &[u8]| {
            let mut tallies = Tallies::default();
            for key in keys {
                let _crowded = tallies.shift(&[*key], Tally::default(), tally(*key, 9));
            }
            tallies
        };
        let two = of(&[1, 2]);
        assert_eq!(two, of(&[2, 1]));
        assert_ne!(two, of(&[1]), "another key");
        let mut parted = two.clone();
        parted.cut((vec![2], tally(1, 9)));
        assert_ne!(two, parted, "the same keys in two");
        assert_eq!(parted.weight(), two.weight());
    }

    #[test]
    fn a_cut_after_or_before_all_the_keys_leaves_no_stretch_of_none() {
        let mut tallies = Tallies::default();
        let _crowded = tallies.shift(&[1], Tally::default(), tally(1, 9));
        let held = starts(&tallies);
        tallies.cut((vec![2], tally(1, 9)));
        assert_eq!(starts(&tallies), held, "no key is after");
        tallies.cut((vec![1], Tally::default()));
        assert_eq!(starts(&tallies), [[1]], "no key is before");
        assert_eq!(tallies.weight(), tally(1, 9).weight);
    }

    #[test]
    fn a_stretch_that_weighs_too_much_is_to_become_two_unless_of_one_key() {
        let one = tally(0, 100).weight.bytes();
        let mut tallies = Tallies::default().of_at_most(one.saturating_mul(2));
        let mut come = |key, len| tallies.shift(&[key], Tally::default(), tally(key, len));
        assert_eq!(come(0, 100), None);
        assert_eq!(come(1, 100), None, "as much as it may");
        let crowded = come(2, 100).unwrap();
        assert_eq!(crowded.bytes, one.saturating_mul(3));
        let first = std::iter::once(Ok(([3], tally(3, 100))));
        let mut next = Tallies::of(first, one).sure();
        let two = next.shift(&[4], Tally::default(), tally(4, 100)).unwrap();
        assert_eq!(two.start(), [3]);
        let mut lone = Tallies::default().of_at_most(one);
        assert_eq!(lone.shift(&[0], Tally::default(), tally(0, 900)), None);
    }

    #[test]
    fn a_stretch_is_cut_where_half_of_it_is_reached() {
        let one = tally(0, 100).weight.bytes();
        let keys = |lens: &'static [usize]| {
            let keys = (0_u8..).zip(lens);
            keys.map(|(key, len)| {
                let versions = History::from(held(*len));
                Ok((Cow::Owned(vec![key]), versions))
            })
        };
        let cut = |lens: &'static [usize], bytes: u64| {
            let start = vec![0];
            let crowded = Crowded { start, bytes };
            let weigh = |key: &[u8], history: History<'_>| Tally::of(key, &history.into_versions());
            let cut = Cutting::Middle(&crowded).of(keys(lens), weigh).sure();
            cut.map(|(at, before)| (at, before.weight.keys()))
        };
        let four = one.saturating_mul(4);
        assert_eq!(cut(&[100; 4], four), Some((vec![2], 2)), "just half");
        let less = four.saturating_sub(2);
        assert_eq!(cut(&[100; 4], less), Some((vec![1], 1)), "a bit less");
        assert_eq!(cut(&[900, 100], one), Some((vec![1], 1)), "not before one");
        assert_eq!(cut(&[900], one), None);
    }
}
