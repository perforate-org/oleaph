//! Shard maps: which shard holds which key.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_storage::Span;

use crate::id::{ShardId, SpaceId};
use crate::shard::{Halves, Handover, Shard};

/// Shards that hold every key of one space exactly once, ordered by
/// the spans of keys they hold.
///
/// A map changes only by whole splits and handovers, so it never has a gap or an
/// overlap: [`ShardMap::locate`] always finds a shard. Each space has
/// a map of its own.
///
/// ```
/// use oleaph_shard::{Epoch, Shard, ShardId, ShardMap, Split};
///
/// let mut map = ShardMap::new();
/// let halves = Shard::first()
///     .split(&Split::new("m", ShardId::new(2), Epoch::ZERO))
///     .expect("inside");
/// map.split(&halves).expect("the shard the map holds");
/// assert_eq!(map.locate(b"apple").id(), ShardId::FIRST);
/// assert_eq!(map.locate(b"melon").id(), ShardId::new(2));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardMap {
    /// The shard that holds the empty key.
    first: Shard,
    /// The shard of every other span, by where the span starts.
    rest: BTreeMap<Vec<u8>, Shard>,
}

/// A split or a handover the map cannot take: a shard it changes is not in
/// the map as it was before, or the new shard's id is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the map does not hold {0} as it was before the change")]
pub struct Stale(ShardId);

impl Default for ShardMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ShardMap {
    /// The map of a new cluster: [`Shard::first`] holds every key of
    /// [`SpaceId::DEFAULT`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            first: Shard::first(),
            rest: BTreeMap::new(),
        }
    }

    /// The map of `space` made of those of `shards` that belong to it,
    /// or `None` unless they hold every key of it exactly once and their
    /// ids differ. Shards of other spaces are passed over, and so is the
    /// meta shard, which is in no map.
    #[must_use]
    pub fn from_shards(space: SpaceId, shards: impl IntoIterator<Item = Shard>) -> Option<Self> {
        let own: Vec<Shard> = shards
            .into_iter()
            .filter(|shard| shard.space() == space && shard.id() != ShardId::META)
            .collect();
        let ids: BTreeSet<ShardId> = own.iter().map(Shard::id).collect();
        let mut spans: Vec<(Span, &Shard)> = own.iter().flat_map(spans).collect();
        spans.sort_by(|(one, _), (other, _)| one.start().cmp(other.start()));
        // Each span ends where the next starts.
        let starts = spans.iter().skip(1).map(|(span, _)| Some(span.start()));
        let tiles = spans
            .iter()
            .zip(starts.chain([None]))
            .all(|((span, _), next)| span.end().bound() == bound_before(next));
        if !tiles || ids.len() != own.len() {
            return None;
        }
        let mut rest: BTreeMap<_, _> = spans
            .into_iter()
            .map(|(span, shard)| (span.start().to_vec(), shard.clone()))
            .collect();
        let (start, first) = rest.pop_first()?;
        start.is_empty().then_some(Self { first, rest })
    }

    /// The space whose keys the map tiles.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.first.space()
    }

    /// The shard that holds `key`.
    #[must_use]
    pub fn locate(&self, key: &[u8]) -> &Shard {
        self.rest
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(key)))
            .next_back()
            .map_or(&self.first, |(_, shard)| shard)
    }

    /// The shard named `id`, if the map holds it.
    #[must_use]
    pub fn get(&self, id: ShardId) -> Option<&Shard> {
        self.iter().find(|shard| shard.id() == id)
    }

    /// The parts of `span` that one shard after another holds, in key
    /// order: a shard comes once for each span of its keys that meets it.
    pub fn parts<'a>(&'a self, span: &Span) -> impl Iterator<Item = (Span, &'a Shard)> + use<'a> {
        let mut rest = Some(span.clone());
        std::iter::from_fn(move || {
            let left = rest.take()?;
            let shard = self.locate(left.start());
            let (part, after) = shard.keys().head(&left)?;
            rest = after;
            Some((part, shard))
        })
    }

    /// Every shard once, in the order of the first keys they hold.
    pub fn iter(&self) -> impl Iterator<Item = &Shard> {
        let rest = self
            .rest
            .iter()
            .filter(|(start, shard)| shard.start() == start.as_slice());
        std::iter::once(&self.first).chain(rest.map(|(_, shard)| shard))
    }

    /// Replaces the shard `halves` split with its two halves.
    ///
    /// # Errors
    ///
    /// [`Stale`] when the map does not hold that shard as it was before the
    /// split: of its space, at an earlier epoch, with the keys of both
    /// halves.
    pub fn split(&mut self, halves: &Halves) -> Result<(), Stale> {
        let (left, right) = (halves.left(), halves.right());
        let before = self.before(left)?;
        let whole = before.keys().without(right.keys()) == *left.keys()
            && right.keys().without(before.keys()).is_empty();
        if !whole || self.get(right.id()).is_some() {
            return Err(Stale(left.id()));
        }
        self.replace([left, right]);
        Ok(())
    }

    /// Replaces the two shards of `handover` with what they became.
    ///
    /// # Errors
    ///
    /// [`Stale`] when the map does not hold one of them as it was before:
    /// of its space, at an earlier epoch, or, for the two together,
    /// with the same keys.
    pub fn hand_over(&mut self, handover: &Handover) -> Result<(), Stale> {
        let (from, to) = (handover.from(), handover.to());
        let (losing, gaining) = (self.before(from)?, self.before(to)?);
        let given = losing.keys().without(from.keys());
        let kept = gaining.keys().without(to.keys()).is_empty();
        if given.is_empty() || !kept || to.keys().without(gaining.keys()) != given {
            return Err(Stale(from.id()));
        }
        self.replace([from, to]);
        Ok(())
    }

    /// The shard `after` was before its latest change.
    fn before(&self, after: &Shard) -> Result<&Shard, Stale> {
        self.get(after.id())
            .filter(|before| before.space() == after.space())
            .filter(|before| before.epoch() < after.epoch())
            .ok_or_else(|| Stale(after.id()))
    }

    /// Puts `shards` in place of the ones that hold their keys now.
    fn replace(&mut self, shards: [&Shard; 2]) {
        let ids = shards.map(Shard::id);
        self.rest.retain(|_, shard| !ids.contains(&shard.id()));
        for (span, shard) in shards.into_iter().flat_map(spans) {
            if span.start().is_empty() {
                self.first = shard.clone();
            } else {
                drop(self.rest.insert(span.start().to_vec(), shard.clone()));
            }
        }
    }
}

/// Each span of `shard`'s keys, with it.
fn spans(shard: &Shard) -> impl Iterator<Item = (Span, &Shard)> {
    shard.keys().iter().map(move |span| (span, shard))
}

/// The end of a span before one that starts at `start`, or of the last.
fn bound_before(start: Option<&[u8]>) -> Bound<&[u8]> {
    start.map_or(Bound::Unbounded, Bound::Excluded)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::ShardMap;
    use crate::id::{Epoch, ShardId, SpaceId};
    use crate::shard::{Shard, Split};
    use oleaph_storage::{End, Span};

    /// A map split at each of `keys` in turn, where it can be.
    fn split_at(keys: &[Vec<u8>]) -> ShardMap {
        let mut map = ShardMap::new();
        let mut next = 2;
        for at in keys {
            let shard = map.locate(at).clone();
            if let Some(halves) =
                shard.split(&Split::new(at.clone(), ShardId::new(next), shard.epoch()))
            {
                map.split(&halves).unwrap();
                next = next.checked_add(1).unwrap();
            }
        }
        map
    }

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0_u8..4, 0..3)
    }

    #[test]
    fn stale_splits_are_refused() {
        let mut map = ShardMap::new();
        assert_eq!(map.iter().count(), 1, "one shard");
        let halves = Shard::first()
            .split(&Split::new("m", ShardId::new(2), Epoch::ZERO))
            .unwrap();
        map.split(&halves).unwrap();
        assert_eq!(map.iter().count(), 2, "two shards");
        assert!(map.split(&halves).is_err(), "twice");
        let again = Shard::first()
            .split(&Split::new("f", ShardId::new(3), Epoch::ZERO))
            .unwrap();
        let error = map.split(&again).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the map does not hold s1 as it was before the change",
            "display"
        );
        let reused = halves
            .left()
            .split(&Split::new("f", ShardId::new(2), halves.left().epoch()))
            .unwrap();
        assert!(map.split(&reused).is_err(), "an id in use");
        let left = halves.left();
        let same_epoch = Shard::new(
            SpaceId::DEFAULT,
            ShardId::FIRST,
            left.keys().iter().next().unwrap(),
            Epoch::ZERO,
        )
        .split(&Split::new("f", ShardId::new(5), Epoch::ZERO))
        .unwrap();
        assert_eq!(same_epoch.left().epoch(), left.epoch(), "the same epoch");
        assert!(
            map.split(&same_epoch).is_err(),
            "a split of the span the map holds, but not at a later epoch"
        );
        let moved = Shard::new(
            SpaceId::DEFAULT,
            ShardId::FIRST,
            Span::FULL,
            halves.left().epoch(),
        )
        .split(&Split::new("f", ShardId::new(6), halves.left().epoch()))
        .unwrap();
        assert!(
            map.split(&moved).is_err(),
            "a later split of a span the map does not hold"
        );
        let unknown = Shard::new(
            SpaceId::DEFAULT,
            ShardId::new(9),
            halves.right().keys().iter().next().unwrap(),
            Epoch::ZERO,
        )
        .split(&Split::new("x", ShardId::new(10), Epoch::ZERO))
        .unwrap();
        assert!(map.split(&unknown).is_err(), "an unknown shard");
        let elsewhere = Shard::new(
            SpaceId::new(4),
            ShardId::new(2),
            halves.right().keys().iter().next().unwrap(),
            halves.right().epoch(),
        )
        .split(&Split::new("x", ShardId::new(11), halves.right().epoch()))
        .unwrap();
        assert!(map.split(&elsewhere).is_err(), "another space's shard");
        assert_eq!(map.get(ShardId::new(2)), Some(halves.right()), "by id");
        assert_eq!(map.get(ShardId::new(9)), None, "not there");
    }

    #[test]
    fn maps_from_shards_must_tile_the_keys() {
        let map = split_at(&[b"f".to_vec(), b"m".to_vec()]);
        let shards: Vec<Shard> = map.iter().cloned().collect();
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, shards.clone()),
            Some(map.clone()),
            "tiled"
        );
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, Vec::new()),
            None,
            "nothing"
        );
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, shards[1..].to_vec()),
            None,
            "no first"
        );
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, shards[..2].to_vec()),
            None,
            "no last"
        );
        let gap = vec![shards[0].clone(), shards[2].clone()];
        assert_eq!(ShardMap::from_shards(SpaceId::DEFAULT, gap), None, "a gap");
        let twice = vec![
            shards[0].clone(),
            shards[1].clone(),
            shards[1].clone(),
            shards[2].clone(),
        ];
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, twice),
            None,
            "an overlap"
        );
        let renamed = Shard::new(
            SpaceId::DEFAULT,
            shards[0].id(),
            shards[2].keys().iter().next().unwrap(),
            shards[2].epoch(),
        );
        let same_id = vec![shards[0].clone(), shards[1].clone(), renamed];
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, same_id),
            None,
            "an id twice"
        );
        let meta = [Shard::whole(SpaceId::DEFAULT, ShardId::META)];
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, meta),
            None,
            "the meta shard alone"
        );
        let mut with_meta = shards.clone();
        with_meta[1] = Shard::new(
            SpaceId::DEFAULT,
            ShardId::META,
            shards[1].keys().iter().next().unwrap(),
            shards[1].epoch(),
        );
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, with_meta),
            None,
            "the meta shard inside"
        );
        let mut besides = shards.clone();
        besides.push(Shard::whole(SpaceId::DEFAULT, ShardId::META));
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, besides),
            ShardMap::from_shards(SpaceId::DEFAULT, shards.clone()),
            "the meta shard beside them"
        );
        let other = SpaceId::new(2);
        let mut mixed = shards.clone();
        mixed[2] = Shard::new(
            other,
            shards[2].id(),
            shards[2].keys().iter().next().unwrap(),
            shards[2].epoch(),
        );
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, mixed.clone()),
            None,
            "a shard of another space leaves a gap"
        );
        assert_eq!(ShardMap::from_shards(other, mixed), None, "nor tiles that");
        let mut beside = shards;
        beside.push(Shard::whole(other, ShardId::new(1)));
        let apart = ShardMap::from_shards(other, beside.clone()).unwrap();
        assert_eq!(apart.space(), other, "a space's own map");
        assert_eq!(apart.iter().count(), 1, "its own shard alone");
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, beside),
            Some(map.clone()),
            "the others pass over it, even with an id it shares"
        );
        assert_eq!(map.space(), SpaceId::DEFAULT, "the default's");
    }

    /// The ids and parts of the shards `span` meets.
    fn parts(map: &ShardMap, span: &Span) -> Vec<(u64, String)> {
        map.parts(span)
            .map(|(part, shard)| (shard.id().get(), part.to_string()))
            .collect()
    }

    fn span(start: &str, end: Option<&str>) -> Span {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.into()));
        Span::new(start, end).unwrap()
    }

    fn owned(parts: &[(u64, &str)]) -> Vec<(u64, String)> {
        parts
            .iter()
            .map(|(id, part)| (*id, (*part).to_owned()))
            .collect()
    }

    #[test]
    fn a_handover_moves_keys_between_shards_the_map_holds() {
        let mut map = split_at(&[b"f".to_vec(), b"m".to_vec()]);
        let ids = [1, 2, 3].map(ShardId::new);
        let hand = |within: &ShardMap, from, keys: &Span, to| {
            let to = within.get(to).unwrap();
            within.get(from).unwrap().hand_over(keys, to)
        };
        let given = hand(&map, ids[0], &span("c", Some("d")), ids[2]).unwrap();
        map.hand_over(&given).unwrap();
        assert_eq!(map.iter().count(), 3, "each shard once");
        assert_eq!(map.locate(b"cc").id(), ids[2], "handed over");
        assert_eq!(map.locate(b"d").id(), ids[0], "past it");
        assert_eq!(
            parts(&map, &Span::FULL),
            owned(&[
                (1, "[, c)"),
                (3, "[c, d)"),
                (1, "[d, f)"),
                (2, "[f, m)"),
                (3, "[m, ..)"),
            ]),
            "a shard once for each span"
        );
        assert_eq!(
            parts(&map, &span("cc", Some("e"))),
            owned(&[(3, "[cc, d)"), (1, "[d, e)")]),
            "the parts inside"
        );
        assert!(map.hand_over(&given).is_err(), "twice");
        // One that touches keys its taker holds makes one span with them.
        let all = hand(&map, ids[2], &span("c", Some("d")), ids[0]).unwrap();
        map.hand_over(&all).unwrap();
        assert_eq!(parts(&map, &Span::FULL).len(), 3, "back as they were");
        let first = hand(&map, ids[0], &span("", Some("a")), ids[1]).unwrap();
        map.hand_over(&first).unwrap();
        assert_eq!(map.locate(b"").id(), ids[1], "the first key");
        assert_eq!(map.iter().count(), 3, "each shard once still");
        let shards: Vec<Shard> = map.iter().cloned().collect();
        assert_eq!(
            ShardMap::from_shards(SpaceId::DEFAULT, shards),
            Some(map.clone()),
            "as from its shards"
        );
        let far = split_at(&[b"b".to_vec(), b"m".to_vec()]);
        let elsewhere = hand(&far, ids[0], &span("a", Some("b")), ids[2]).unwrap();
        let mut before = split_at(&[b"f".to_vec(), b"m".to_vec()]);
        assert!(before.hand_over(&elsewhere).is_err(), "of other keys");
        let short = split_at(&[b"f".to_vec(), b"n".to_vec()]);
        let losing = hand(&short, ids[0], &span("a", Some("b")), ids[2]).unwrap();
        assert!(before.hand_over(&losing).is_err(), "its taker held more");
    }

    #[test]
    fn a_shard_hands_over_only_some_of_its_own_keys_to_another() {
        let map = split_at(&[b"f".to_vec()]);
        let (one, two) = (map.locate(b"a"), map.locate(b"f"));
        let keys = span("b", Some("c"));
        assert!(one.hand_over(&keys, two).is_some(), "its keys");
        assert_eq!(two.hand_over(&keys, one), None, "another's");
        let past = span("e", Some("g"));
        assert_eq!(one.hand_over(&past, two), None, "partly another's");
        assert_eq!(one.hand_over(&span("", Some("f")), two), None, "all");
        assert_eq!(one.hand_over(&keys, one), None, "to itself");
        let other = Shard::whole(SpaceId::new(4), ShardId::new(2));
        assert_eq!(one.hand_over(&keys, &other), None, "another space");
        let meta = Shard::whole(SpaceId::DEFAULT, ShardId::META);
        assert_eq!(one.hand_over(&keys, &meta), None, "to the meta shard");
        assert_eq!(meta.hand_over(&keys, two), None, "from the meta shard");
    }

    proptest! {
        /// However shards split and hand keys over, each key has one
        /// shard, and the parts of a span are its keys, each with the
        /// shard that holds them.
        #[test]
        fn every_key_has_one_shard(
            keys in proptest::collection::vec(key(), 0..8),
            moves in proptest::collection::vec((key(), key(), key()), 0..8),
            asked in (key(), proptest::option::of(key())),
            probe in key(),
        ) {
            let mut map = split_at(&keys);
            for (start, end, to) in moves {
                let Some(given) = Span::new(start, End::Before(end)) else {
                    continue;
                };
                let (from, to) = (map.locate(given.start()), map.locate(&to));
                if let Some(handover) = from.hand_over(&given, to) {
                    map.hand_over(&handover).unwrap();
                }
            }
            let holders: Vec<&Shard> = map.iter().filter(|shard| shard.keys().contains(&probe)).collect();
            prop_assert_eq!(holders.len(), 1, "exactly one holder");
            prop_assert_eq!(map.locate(&probe), holders[0], "located");
            let shards: Vec<Shard> = map.iter().cloned().collect();
            prop_assert_eq!(ShardMap::from_shards(SpaceId::DEFAULT, shards), Some(map.clone()), "tiled");
            if let Some(span) = Span::new(asked.0, asked.1.map_or(End::Unbounded, End::Before)) {
                let found: Vec<&Shard> = map
                    .parts(&span)
                    .filter(|(part, _)| part.contains(&probe))
                    .map(|(_, shard)| shard)
                    .collect();
                let expected: Vec<&Shard> = holders.into_iter().filter(|_| span.contains(&probe)).collect();
                prop_assert_eq!(found, expected, "the part that holds it");
            }
        }
    }
}
