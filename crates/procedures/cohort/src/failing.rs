//! Whom the versions of an app failed while a new one was on its way to
//! everybody.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::{DecodeError, Reader};

use crate::cohort::Cohort;
use crate::person::Person;
use crate::share::Share;

/// The most people that a [`Failing`] counts. Whether one version fails more
/// than the other shows long before that many were failed.
const MOST_FAILED: usize = 1024;

/// The most people that a [`Failing`] counts of those failed in the shadow,
/// where a few are enough.
const MOST_IN_SHADOW: usize = 64;

/// Whom a version of an app failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "someone was failed or was not, and whoever counts them has to know which"
)]
pub enum Failed {
    /// This person, who was answered so.
    Truly(Person),
    /// Nobody: the new version alone fails a request of this person, which it
    /// was tried on after the other had answered it.
    InShadow(Person),
}

/// The people that either version of an app failed in one rollout.
///
/// Each is counted once, at the share of the first time: one whose device is
/// broken is failed any number of times, which says no more than the first.
///
/// Which version failed someone follows from who they are and the share, so
/// whoever reports this cannot say otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failing {
    turn: u64,
    /// [`MOST_FAILED`] at most.
    people: BTreeMap<Person, Share>,
    /// Those of [`Failed::InShadow`], [`MOST_IN_SHADOW`] at most.
    in_shadow: BTreeSet<Person>,
}

impl Failing {
    /// Nobody yet, in the rollout of `turn`.
    #[must_use]
    pub const fn new(turn: u64) -> Self {
        Self {
            turn,
            people: BTreeMap::new(),
            in_shadow: BTreeSet::new(),
        }
    }

    /// Which rollout of the app it is of.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// Counts whom a version `failed` while the new one went to `cohort`. The people of a rollout before that are counted no more, and
    /// those of one that is over are not counted.
    pub fn count(&mut self, cohort: Cohort, failed: Failed) {
        let mut one = Self::new(cohort.turn());
        match failed {
            Failed::Truly(person) => drop(one.people.insert(person, cohort.share())),
            Failed::InShadow(person) => drop(one.in_shadow.insert(person)),
        }
        self.join(&one);
    }

    /// Counts those that `other` does, too: who is in both failed first at
    /// the smaller share. Of two rollouts, the later one stands.
    pub fn join(&mut self, other: &Self) {
        if other.turn < self.turn {
            return;
        }
        if other.turn > self.turn {
            *self = Self::new(other.turn);
        }
        for (person, share) in &other.people {
            if let Some(first) = self.people.get_mut(person) {
                *first = (*first).min(*share);
            } else if self.people.len() < MOST_FAILED {
                let _new = self.people.insert(*person, *share);
            }
        }
        for person in &other.in_shadow {
            if self.in_shadow.len() < MOST_IN_SHADOW {
                let _new = self.in_shadow.insert(*person);
            }
        }
    }

    /// How many people were failed at each share: those who got the new
    /// version, and those who did not.
    ///
    /// While nobody gets it, it fails nobody: so those of
    /// [`Share::NOBODY`] whom it failed are those it failed in the shadow.
    #[must_use]
    pub fn counts(&self) -> BTreeMap<Share, (u32, u32)> {
        let mut counts = BTreeMap::<Share, (u32, u32)>::new();
        for (person, share) in &self.people {
            let (new, old) = counts.entry(*share).or_default();
            let of = if Cohort::new(self.turn, *share).holds(*person) {
                new
            } else {
                old
            };
            *of = of.saturating_add(1);
        }
        if !self.in_shadow.is_empty() {
            // `MOST_IN_SHADOW` at most.
            let shadowed = u32::try_from(self.in_shadow.len()).unwrap_or(u32::MAX);
            counts.entry(Share::NOBODY).or_default().0 = shadowed;
        }
        counts
    }

    /// Appends `turn u64 | count u32 | (person | share)* | count u32 | person*`:
    /// those in the shadow are the last.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        // `MOST_FAILED` at most.
        let count = u32::try_from(self.people.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (person, share) in &self.people {
            person.encode(out);
            share.encode(out);
        }
        // `MOST_IN_SHADOW` at most.
        let shadowed = u32::try_from(self.in_shadow.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&shadowed.to_le_bytes());
        for person in &self.in_shadow {
            person.encode(out);
        }
    }

    /// Reads what [`Failing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or counts too many people or one twice.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let turn = reader.read()?;
        let count = few(reader, MOST_FAILED)?;
        let person = |_| Ok((Person::decode(reader)?, Share::decode(reader)?));
        let people: BTreeMap<_, _> = (0..count).map(person).collect::<Result<_, _>>()?;
        if people.len() < count {
            return Err(DecodeError::Invalid);
        }
        let shadowed = few(reader, MOST_IN_SHADOW)?;
        let in_shadow = (0..shadowed).map(|_| Person::decode(reader));
        let in_shadow: BTreeSet<_> = in_shadow.collect::<Result<_, _>>()?;
        if in_shadow.len() < shadowed {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            turn,
            people,
            in_shadow,
        })
    }
}

/// Reads a count of `most` at most.
fn few(reader: &mut Reader<'_>, most: usize) -> Result<usize, DecodeError> {
    let count = usize::try_from(reader.read::<u32>()?).unwrap_or(usize::MAX);
    if count > most {
        return Err(DecodeError::Invalid);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cohort(turn: u64, share: &str) -> Cohort {
        Cohort::new(turn, share.parse().unwrap())
    }

    fn someone(number: u32) -> Person {
        Person::named(&number.to_le_bytes())
    }

    /// The people `numbers`, all failed as `cohort` got the new version.
    fn failing(cohort: Cohort, numbers: impl IntoIterator<Item = u32>) -> Failing {
        let mut failing = Failing::new(0);
        for number in numbers {
            failing.count(cohort, Failed::Truly(someone(number)));
        }
        failing
    }

    /// Whom `failing` counts, by the share.
    fn all(failing: &Failing) -> Vec<(String, u32)> {
        let counts = failing.counts().into_iter();
        counts
            .map(|(share, (new, old))| (share.to_string(), new.saturating_add(old)))
            .collect()
    }

    //= docs/apps.md#when-it-stops-by-itself
    //# Each is counted once, so a single broken device does not stop a
    //# version.
    #[test]
    fn each_is_counted_once_and_by_the_version_they_got() {
        let half = cohort(1, "50%");
        let failing = failing(half, (0..100).chain(0..50));
        let new = (0..100).filter(|number| half.holds(someone(*number)));
        let new = u32::try_from(new.count()).unwrap();
        assert!((30..70).contains(&new), "{new}");
        let counts = failing.counts().into_iter().collect::<Vec<_>>();
        assert_eq!(counts, [(half.share(), (new, 100 - new))]);
    }

    #[test]
    fn who_was_failed_before_counts_at_the_share_of_that_time() {
        let mut some = failing(cohort(1, "50%"), [1, 2, 3]);
        let first = failing(cohort(1, "5%"), [3, 4]);
        some.join(&first);
        assert_eq!(all(&some), [("5%".into(), 2), ("50%".into(), 2)]);
        let mut other = first;
        other.join(&some);
        assert_eq!(other, some, "whoever is joined to whom");
    }

    #[test]
    fn the_later_rollout_stands() {
        let [first, second] = [1, 2].map(|turn| failing(cohort(turn, "5%"), [1, 2]));
        let mut joined = first.clone();
        joined.join(&second);
        assert_eq!(joined, second);
        joined.join(&first);
        assert_eq!(joined, second);
        assert_eq!(joined.turn(), 2);
    }

    #[test]
    fn no_more_are_counted_than_tell_enough() {
        let few = cohort(1, "5%");
        let full = failing(few, 0..1024);
        assert_eq!(all(&full), [("5%".into(), 1024)]);
        assert_eq!(failing(few, 0..1025), full);
    }

    /// Those of `numbers` failed in the shadow.
    fn shadowed(turn: u64, numbers: impl IntoIterator<Item = u32>) -> Failing {
        let mut failing = Failing::new(turn);
        for number in numbers {
            failing.count(cohort(turn, "0%"), Failed::InShadow(someone(number)));
        }
        failing
    }

    #[test]
    fn those_in_the_shadow_count_apart() {
        let mut some = shadowed(1, [1, 2, 2]);
        assert_eq!(
            some.counts().into_iter().collect::<Vec<_>>(),
            [(Share::NOBODY, (2, 0))]
        );
        some.join(&failing(cohort(1, "0%"), [1, 7]));
        some.join(&shadowed(1, [2, 3]));
        let counts = some.counts().into_iter().collect::<Vec<_>>();
        assert_eq!(counts, [(Share::NOBODY, (3, 2))]);
        some.join(&shadowed(2, [9]));
        assert_eq!(some, shadowed(2, [9]));
        assert_eq!(
            shadowed(1, 0..65),
            shadowed(1, 0..64),
            "no more than tell enough"
        );
        assert_ne!(shadowed(1, 0..64), shadowed(1, 0..63));
    }

    #[test]
    fn who_was_failed_reads_as_it_is_written() {
        let few = cohort(7, "5%");
        for failing in [
            Failing::new(3),
            shadowed(7, 0..3),
            shadowed(7, 0..64),
            failing(few, 0..5),
            failing(few, 0..1024),
        ] {
            let mut out = Vec::new();
            failing.encode(&mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Failing::decode(&mut reader), Ok(failing));
            assert!(reader.finish().is_ok());
        }
    }

    #[test]
    fn what_counts_too_many_or_one_twice_is_refused() {
        let refused = |numbers: &[u32]| {
            let mut out = 1_u64.to_le_bytes().to_vec();
            out.extend_from_slice(&u32::try_from(numbers.len()).unwrap().to_le_bytes());
            for number in numbers {
                someone(*number).encode(&mut out);
                Share::NOBODY.encode(&mut out);
            }
            out.extend_from_slice(&0_u32.to_le_bytes());
            Failing::decode(&mut Reader::new(&out)) == Err(DecodeError::Invalid)
        };
        assert!(!refused(&[1, 2]));
        assert!(refused(&[1, 1]));
        assert!(refused(&(0..1025).collect::<Vec<_>>()));
        let unread = |numbers: &[u32]| {
            let mut out = 1_u64.to_le_bytes().to_vec();
            out.extend_from_slice(&0_u32.to_le_bytes());
            out.extend_from_slice(&u32::try_from(numbers.len()).unwrap().to_le_bytes());
            for number in numbers {
                someone(*number).encode(&mut out);
            }
            Failing::decode(&mut Reader::new(&out)) == Err(DecodeError::Invalid)
        };
        assert!(!unread(&[1, 2]));
        assert!(unread(&[1, 1]));
        assert!(unread(&(0..65).collect::<Vec<_>>()));
    }
}
