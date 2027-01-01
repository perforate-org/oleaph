//! What the keys of a state count against each app, stretch by stretch: so
//! that a split tells what each half counts by reading the keys of one.

use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};

use crate::command::kept::usage::charge::OBJECTS;
use crate::command::kept::usage::{Recount, charged};
use crate::group::APPS;
use crate::span::{End, Span};
use crate::state::medium::tallies::{Crowded, Cutting, Tallies, Tally};
use crate::state::medium::{Areas, Record};
use crate::state::{Depth, History, Keys, Version};

/// How many bytes the keys of a stretch count at most, unless it is of one
/// key: a split reads one, and a checkpoint holds a line for each.
///
/// So few in tests that a few short keys are of several.
const MOST: u64 = if cfg!(test) { 48 } else { 256 << 10 };

/// What the keys of a state count, stretch by stretch, of those that count
/// anything.
///
/// It follows from the keys, and is no part of the state; a checkpoint holds
/// it [beside](Self::encode), as finding it again reads them.
#[derive(Debug, Clone, Default)]
pub(in crate::state) enum Charges {
    /// Not known yet: a split has to read all that may count.
    #[default]
    Unknown,
    /// The medium keeps them.
    Apart,
    /// The state does.
    Here(Tallies),
}

/// What `key`, which holds `history`, counts.
fn tally(key: &[u8], history: &History<'_>) -> Tally {
    Tally::charged(history.value().and_then(|value| charged(key, value)))
}

/// Those of `keys` between `start` and `end` that may count, in order, each as
/// of `newest`: the others, however many lie there, are not read.
fn counting<'k, K: Keys>(
    keys: &'k K,
    (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    newest: Version,
) -> impl Iterator<Item = Result<Record<'k>, K::Error>> {
    [APPS, OBJECTS].into_iter().flat_map(move |prefix| {
        let all = Span::new(prefix, End::past_prefix(prefix));
        let within = all.map(|span| {
            let (start, end) = span.clip(start, end);
            keys.range(start, end, Depth::last(newest))
        });
        within.into_iter().flatten()
    })
}

/// Has `tallies` count the stretch that is `crowded` as two.
fn halve<K: Keys>(
    tallies: &mut Tallies,
    crowded: &Crowded,
    (keys, newest): (&K, Version),
) -> Result<(), K::Error> {
    let after = tallies.after(crowded.start());
    let end = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
    let within = counting(keys, (Bound::Included(crowded.start()), end), newest);
    let middle = Cutting::Middle(crowded);
    if let Some(cut) = middle.of(within, |key, history| tally(key, &history))? {
        tallies.cut(cut);
    }
    Ok(())
}

impl Charges {
    /// Those of `keys`, which holds none yet, for their state to keep, unless
    /// the medium does.
    pub(in crate::state) fn none<K: Keys>(keys: &K) -> Self {
        if keys.areas().is_some() {
            Self::Apart
        } else {
            Self::Here(Tallies::default().of_at_most(MOST))
        }
    }

    /// What they come to for each app, unless they are not known here.
    #[cfg(test)]
    pub(in crate::state) fn areas(&self) -> Option<Areas> {
        match self {
            Self::Unknown | Self::Apart => None,
            Self::Here(tallies) => Some(tallies.areas()),
        }
    }

    /// Those of `keys`, none newer than `newest`, for their state to keep,
    /// unless the medium does: it reads all that may count.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(in crate::state) fn of<K: Keys>(keys: &K, newest: Version) -> Result<Self, K::Error> {
        if keys.areas().is_some() {
            return Ok(Self::Apart);
        }
        let all = (Bound::Unbounded, Bound::Unbounded);
        let told = counting(keys, all, newest).map(|record| {
            record.map(|(key, history)| {
                let tally = tally(&key, &history);
                (key, tally)
            })
        });
        Ok(Self::Here(Tallies::of(told, MOST)?))
    }

    /// Counts that `changed`, a key of `keys`, changed as `recount` says, if it did.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(in crate::state) fn wrote<K: Keys>(
        &mut self,
        (changed, recount): (&[u8], Option<Recount>),
        keys: &K,
        newest: Version,
    ) -> Result<(), K::Error> {
        let (Self::Here(tallies), Some(recount)) = (self, recount) else {
            return Ok(());
        };
        let [before, now] = recount.into_parts().map(Tally::charged);
        let crowded = tallies.shift(changed, before, now);
        crowded.map_or(Ok(()), |crowded| halve(tallies, &crowded, (keys, newest)))
    }

    /// What each lane counts by, with its keys parted before each of `cuts`:
    /// to [unite](Self::unite) once they are done.
    pub(in crate::state) fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        match self {
            Self::Unknown => vec![Self::Unknown; cuts.len().saturating_add(1)],
            Self::Apart => vec![Self::Apart; cuts.len().saturating_add(1)],
            Self::Here(tallies) => {
                let lanes = tallies.part(cuts).into_iter();
                lanes.map(Self::Here).collect()
            }
        }
    }

    /// Takes in what `lanes` counted, all it was last [parted](Self::part)
    /// into, whose keys `keys` holds again.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(in crate::state) fn unite<K: Keys>(
        &mut self,
        lanes: Vec<Self>,
        (keys, newest): (&K, Version),
    ) -> Result<(), K::Error> {
        let Self::Here(tallies) = self else {
            return Ok(());
        };
        let counted = lanes.into_iter().filter_map(|lane| match lane {
            Self::Here(lane) => Some(lane),
            Self::Unknown | Self::Apart => None,
        });
        let crowded: Vec<_> = counted.flat_map(|lane| tallies.join(lane)).collect();
        crowded
            .iter()
            .try_for_each(|stretch| halve(tallies, stretch, (keys, newest)))
    }

    /// Hands on those of the keys at or after `at` of `keys`, which holds
    /// them all still, with what they count against each app.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(in crate::state) fn split_off<K: Keys>(
        &mut self,
        at: &[u8],
        keys: &K,
        newest: Version,
    ) -> Result<Option<(Self, Areas)>, K::Error> {
        if matches!(self, Self::Unknown) {
            *self = Self::of(keys, newest)?;
        }
        let Self::Here(tallies) = self else {
            return Ok(None);
        };
        if let Some(start) = tallies.within(at) {
            let within = (Bound::Included(start.as_slice()), Bound::Excluded(at));
            let before = counting(keys, within, newest);
            let cut = Cutting::Key(at).of(before, |key, history| tally(key, &history))?;
            if let Some(cut) = cut {
                tallies.cut(cut);
            }
        }
        let right = tallies.split_off(at);
        let areas = right.areas();
        Ok(Some((Self::Here(right), areas)))
    }

    /// Writes them: `2 u8 |` then as [`Tallies::encode`] does, `1 u8` when the
    /// medium keeps them, or `0 u8` when they are not known.
    pub(in crate::state) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Unknown => out.write_all(&[0]),
            Self::Apart => out.write_all(&[1]),
            Self::Here(tallies) => {
                out.write_all(&[2])?;
                tallies.encode(out)
            }
        }
    }

    /// Reads what [`Charges::encode`] wrote.
    pub(in crate::state) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::Apart),
            2 => Ok(Self::Here(Tallies::decode(reader)?.of_at_most(MOST))),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}
