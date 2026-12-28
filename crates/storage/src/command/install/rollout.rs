//! A new version of an app that some people get before everybody does.
//!
//! Whoever a call is of has a number for each rollout, which stays theirs
//! while more people get the version, so nobody goes back and forth between
//! two. The shard works it out as it applies the call, from who the call
//! says it is of ([`Person`]) and the version's turn: the node that sent it
//! may not know of the rollout yet, or no longer. The rules are checked in
//! `specs/rollout`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

use crate::command::body::Digest;

/// The key derivation context of a person's name.
const PERSON: &str = "oleaph 2026-12 person who calls an app";

/// The key derivation context of a person's number in a rollout.
const NUMBER: &str = "oleaph 2026-12 number of a person in a rollout";

/// How many hundredths of a percent are one.
const PERCENT: u16 = 100;

/// How many numbers there are: one for each hundredth of a percent.
const NUMBERS: u16 = 100 * PERCENT;

/// Whom a call of an app is of, as far as the choice of the app's version
/// goes: a browser, a principal, or whatever else tells its calls apart. It
/// proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Person([u8; 16]);

impl Person {
    /// The person that `name` tells apart from others.
    #[must_use]
    pub fn named(name: &[u8]) -> Self {
        let mut person = [0; 16];
        blake3::Hasher::new_derive_key(PERSON)
            .update(name)
            .finalize_xof()
            .fill(&mut person);
        Self(person)
    }

    /// The person's number, below [`NUMBERS`], in the rollout of `turn`.
    fn number(self, turn: u64) -> u16 {
        let mut drawn = [0; 8];
        blake3::Hasher::new_derive_key(NUMBER)
            .update(&turn.to_le_bytes())
            .update(&self.0)
            .finalize_xof()
            .fill(&mut drawn);
        // The remainder is below `NUMBERS`, which is not zero.
        u64::from_le_bytes(drawn)
            .checked_rem(u64::from(NUMBERS))
            .and_then(|number| u16::try_from(number).ok())
            .unwrap_or(0)
    }

    /// Appends `0` for no one, or `1 | person`.
    pub(crate) fn put(person: Option<Self>, out: &mut Vec<u8>) {
        match person {
            None => out.push(NO_ONE),
            Some(Self(person)) => {
                out.push(SOMEONE);
                out.extend_from_slice(&person);
            }
        }
    }

    /// Reads what [`Person::put`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NO_ONE => Ok(None),
            SOMEONE => reader.read().map(|person| Some(Self(person))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The tag of no one.
const NO_ONE: u8 = 0;
/// The tag of a person.
const SOMEONE: u8 = 1;

/// How many of the people get a version, in hundredths of a percent.
///
/// Its text form is a percentage: `5%`, `12.5%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Share(u16);

/// The text names no share of the people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a share of the people: 0% to 100%, with two decimals at most, as `5%` or `12.5%`")]
#[non_exhaustive]
pub struct BadShare;

impl Share {
    /// Nobody.
    pub const NOBODY: Self = Self(0);

    /// Everybody.
    pub const EVERYBODY: Self = Self(NUMBERS);

    /// Whether it holds whoever has `number`.
    const fn holds(self, number: u16) -> bool {
        number < self.0
    }

    /// The share of `hundredths` of a percent, if there are no more than
    /// that.
    const fn new(hundredths: u16) -> Option<Self> {
        if hundredths > NUMBERS {
            return None;
        }
        Some(Self(hundredths))
    }

    /// How many hundredths of a percent it is.
    #[must_use]
    pub const fn hundredths(self) -> u16 {
        self.0
    }

    /// Appends its hundredths of a percent.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Share::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or is more than everybody.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.read()?).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // At least the one digit before the point.
        let digits = format!("{:03}", self.0);
        let (whole, rest) = digits.split_at(digits.len().saturating_sub(2));
        match rest.trim_end_matches('0') {
            "" => write!(f, "{whole}%"),
            rest => write!(f, "{whole}.{rest}%"),
        }
    }
}

impl FromStr for Share {
    type Err = BadShare;

    fn from_str(text: &str) -> Result<Self, BadShare> {
        let number = text.strip_suffix('%').ok_or(BadShare)?;
        let (whole, rest) = number.split_once('.').unwrap_or((number, "0"));
        let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        if !digits(whole) || !digits(rest) || rest.is_empty() || rest.len() > 2 {
            return Err(BadShare);
        }
        // `5` after the point is fifty hundredths.
        let rest: u16 = format!("{rest:0<2}").parse().map_err(|_| BadShare)?;
        whole
            .parse::<u16>()
            .ok()
            .and_then(|whole| whole.checked_mul(PERCENT)?.checked_add(rest))
            .and_then(Self::new)
            .ok_or(BadShare)
    }
}

/// A version of an app on its way to everybody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    digest: Digest,
    turn: u64,
    share: Share,
}

impl Candidate {
    /// The version of `digest`, which `share` of the people get. `turn` is
    /// the app's count of rollouts and other changes of the version it runs,
    /// so that the same version once more starts with other people.
    #[must_use]
    pub const fn new(digest: Digest, turn: u64, share: Share) -> Self {
        Self {
            digest,
            turn,
            share,
        }
    }

    /// The version.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Which rollout of the app it is.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// How many of the people get it.
    #[must_use]
    pub const fn share(&self) -> Share {
        self.share
    }

    /// The same, for `share` of the people.
    #[must_use]
    pub const fn widened(self, share: Share) -> Self {
        Self { share, ..self }
    }

    /// Whether `person` gets it.
    #[must_use]
    pub fn is_for(&self, person: Person) -> bool {
        self.share.holds(person.number(self.turn))
    }

    /// Appends `digest | turn u64 | share u16`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        self.digest.encode(out);
        out.extend_from_slice(&self.turn.to_le_bytes());
        self.share.encode(out);
    }

    /// Reads what [`Candidate::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or is for more than everybody.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (digest, turn) = (Digest::decode(reader)?, reader.read()?);
        Ok(Self::new(digest, turn, Share::decode(reader)?))
    }
}

/// The most people that a [`Failing`] counts. Whether one version fails more
/// than the other shows long before that many were failed.
const MOST_FAILED: usize = 1024;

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
}

impl Failing {
    /// Nobody yet, in the rollout of `turn`.
    #[must_use]
    pub const fn new(turn: u64) -> Self {
        Self {
            turn,
            people: BTreeMap::new(),
        }
    }

    /// Which rollout of the app it is of.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// Counts `person`, whom a version failed while `candidate` was on its
    /// way. The people of a rollout before that are counted no more, and
    /// those of one that is over are not counted.
    pub(crate) fn count(&mut self, candidate: &Candidate, person: Person) {
        let mut one = Self::new(candidate.turn);
        let _first = one.people.insert(person, candidate.share);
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
    }

    /// How many people were failed at each share: those who got the new
    /// version, and those who did not.
    #[must_use]
    pub fn counts(&self) -> BTreeMap<Share, (u32, u32)> {
        let mut counts = BTreeMap::<Share, (u32, u32)>::new();
        for (person, share) in &self.people {
            let (new, old) = counts.entry(*share).or_default();
            let of = if share.holds(person.number(self.turn)) {
                new
            } else {
                old
            };
            *of = of.saturating_add(1);
        }
        counts
    }

    /// Appends `turn u64 | count u32 | (person | share)*`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        // `MOST_FAILED` at most.
        let count = u32::try_from(self.people.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (person, share) in &self.people {
            out.extend_from_slice(&person.0);
            share.encode(out);
        }
    }

    /// Reads what [`Failing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or counts too many people or one twice.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let turn = reader.read()?;
        let count = usize::try_from(reader.read::<u32>()?).unwrap_or(usize::MAX);
        if count > MOST_FAILED {
            return Err(DecodeError::Invalid);
        }
        let person = |_| Ok((Person(reader.read()?), Share::decode(reader)?));
        let people: BTreeMap<_, _> = (0..count).map(person).collect::<Result<_, _>>()?;
        if people.len() < count {
            return Err(DecodeError::Invalid);
        }
        Ok(Self { turn, people })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{BadShare, Candidate, DecodeError, Failing, NUMBERS, Person, Reader, Share};
    use crate::command::body::Digest;

    fn candidate(turn: u64, share: &str) -> Candidate {
        Candidate::new(Digest::component(b"new"), turn, share.parse().unwrap())
    }

    fn people() -> impl Iterator<Item = Person> {
        (0_u32..20_000).map(|person| Person::named(&person.to_le_bytes()))
    }

    #[test]
    fn a_share_of_the_people_gets_it() {
        for (share, about) in [("5%", 1_000), ("25%", 5_000), ("50%", 10_000)] {
            let candidate = candidate(7, share);
            let got = people().filter(|person| candidate.is_for(*person)).count();
            assert!(got.abs_diff(about) < 300, "{share}: {got} of 20,000");
        }
        assert!(!people().any(|person| candidate(7, "0%").is_for(person)));
        assert!(people().all(|person| candidate(7, "100%").is_for(person)));
    }

    #[test]
    fn another_rollout_starts_with_other_people() {
        let (one, next) = (candidate(1, "5%"), candidate(2, "5%"));
        let both = people().filter(|person| one.is_for(*person) && next.is_for(*person));
        // Of 1,000, five in a hundred.
        assert!((20..100).contains(&both.count()));
    }

    #[test]
    fn a_share_is_written_as_a_percentage() {
        for (text, hundredths) in [
            ("0%", 0),
            ("0.01%", 1),
            ("5%", 500),
            ("12.5%", 1_250),
            ("33.33%", 3_333),
            ("7.05%", 705),
            ("100%", NUMBERS),
        ] {
            assert_eq!(text.parse(), Ok(Share(hundredths)));
            assert_eq!(Share(hundredths).to_string(), text);
        }
        assert_eq!("12.50%".parse(), Ok(Share(1_250)));
        assert_eq!("0%".parse(), Ok(Share::NOBODY));
        assert_eq!("100%".parse(), Ok(Share::EVERYBODY));
        for bad in [
            "", "%", "5", "5 %", "-5%", "+5%", "5.%", "5.125%", "5.+1%", ".5%", "100.01%", "101%",
            "655%", "65536%", "5%%",
        ] {
            assert_eq!(bad.parse::<Share>(), Err(BadShare), "{bad}");
        }
    }

    proptest! {
        #[test]
        fn nobody_goes_back_as_more_get_it(
            name in prop::collection::vec(any::<u8>(), 0..32),
            turn: u64,
            shares in (0..=NUMBERS, 0..=NUMBERS),
        ) {
            let (few, more) = (shares.0.min(shares.1), shares.0.max(shares.1));
            let candidate = Candidate::new(Digest::component(b"new"), turn, Share(few));
            let person = Person::named(&name);
            prop_assert!(
                !candidate.is_for(person) || candidate.widened(Share(more)).is_for(person)
            );
        }
    }

    fn someone(number: u32) -> Person {
        Person::named(&number.to_le_bytes())
    }

    /// The people `numbers`, all failed as `candidate` was on its way.
    fn failing(candidate: &Candidate, numbers: impl IntoIterator<Item = u32>) -> Failing {
        let mut failing = Failing::new(0);
        for number in numbers {
            failing.count(candidate, someone(number));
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

    #[test]
    fn each_is_counted_once_and_by_the_version_they_got() {
        let half = candidate(1, "50%");
        let failing = failing(&half, (0..100).chain(0..50));
        let new = (0..100).filter(|number| half.is_for(someone(*number)));
        let new = u32::try_from(new.count()).unwrap();
        assert!((30..70).contains(&new), "{new}");
        let counts = failing.counts().into_iter().collect::<Vec<_>>();
        assert_eq!(counts, [(half.share(), (new, 100 - new))]);
    }

    #[test]
    fn who_was_failed_before_counts_at_the_share_of_that_time() {
        let mut some = failing(&candidate(1, "50%"), [1, 2, 3]);
        let first = failing(&candidate(1, "5%"), [3, 4]);
        some.join(&first);
        assert_eq!(all(&some), [("5%".into(), 2), ("50%".into(), 2)]);
        let mut other = first;
        other.join(&some);
        assert_eq!(other, some, "whoever is joined to whom");
    }

    #[test]
    fn the_later_rollout_stands() {
        let [first, second] = [1, 2].map(|turn| failing(&candidate(turn, "5%"), [1, 2]));
        let mut joined = first.clone();
        joined.join(&second);
        assert_eq!(joined, second);
        joined.join(&first);
        assert_eq!(joined, second);
        assert_eq!(joined.turn(), 2);
    }

    #[test]
    fn no_more_are_counted_than_tell_enough() {
        let few = candidate(1, "5%");
        let full = failing(&few, 0..1024);
        assert_eq!(all(&full), [("5%".into(), 1024)]);
        assert_eq!(failing(&few, 0..1025), full);
    }

    #[test]
    fn who_was_failed_reads_as_it_is_written() {
        let few = candidate(7, "5%");
        for failing in [Failing::new(3), failing(&few, 0..5), failing(&few, 0..1024)] {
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
                out.extend_from_slice(&someone(*number).0);
                Share::NOBODY.encode(&mut out);
            }
            Failing::decode(&mut Reader::new(&out)) == Err(DecodeError::Invalid)
        };
        assert!(!refused(&[1, 2]));
        assert!(refused(&[1, 1]));
        assert!(refused(&(0..1025).collect::<Vec<_>>()));
    }
}
