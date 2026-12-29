//! The people who get a new version of an app before everybody does.

use oleaph_codec::{DecodeError, Reader};

use crate::person::Person;
use crate::share::Share;

/// The people who get a new version of an app: a share of all, whom the turn
/// draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cohort {
    turn: u64,
    share: Share,
}

impl Cohort {
    /// The `share` of all in the rollout of `turn`, which is the app's count
    /// of rollouts and other changes of the version it runs: so the same
    /// version once more starts with other people.
    #[must_use]
    pub const fn new(turn: u64, share: Share) -> Self {
        Self { turn, share }
    }

    /// Which rollout of the app it is of.
    #[must_use]
    pub const fn turn(self) -> u64 {
        self.turn
    }

    /// How many of all people it is.
    #[must_use]
    pub const fn share(self) -> Share {
        self.share
    }

    /// The same, for `share` of the people.
    #[must_use]
    pub const fn widened(self, share: Share) -> Self {
        Self { share, ..self }
    }

    /// Whether `person` is one of them.
    #[must_use]
    pub fn holds(self, person: Person) -> bool {
        person.number(self.turn) < self.share.hundredths()
    }

    /// Appends `turn u64 | share u16`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        self.share.encode(out);
    }

    /// Reads what [`Cohort::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or is more than everybody.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let turn = reader.read()?;
        Share::decode(reader).map(|share| Self::new(turn, share))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn cohort(turn: u64, share: &str) -> Cohort {
        Cohort::new(turn, share.parse().unwrap())
    }

    fn people() -> impl Iterator<Item = Person> {
        (0_u32..20_000).map(|person| Person::named(&person.to_le_bytes()))
    }

    #[test]
    fn a_share_of_the_people_gets_it() {
        for (share, about) in [("5%", 1_000), ("25%", 5_000), ("50%", 10_000)] {
            let cohort = cohort(7, share);
            let got = people().filter(|person| cohort.holds(*person)).count();
            assert!(got.abs_diff(about) < 300, "{share}: {got} of 20,000");
        }
        assert!(!people().any(|person| cohort(7, "0%").holds(person)));
        assert!(people().all(|person| cohort(7, "100%").holds(person)));
    }

    //= docs/apps.md#who-gets-it
    //# the next version starts with other people
    #[test]
    fn another_rollout_starts_with_other_people() {
        let (one, next) = (cohort(1, "5%"), cohort(2, "5%"));
        let both = people().filter(|person| one.holds(*person) && next.holds(*person));
        // Of 1,000, five in a hundred.
        assert!((20..100).contains(&both.count()));
    }

    #[test]
    fn a_cohort_reads_as_it_is_written() {
        let few = cohort(7, "5%");
        let more = few.widened("25%".parse().unwrap());
        assert_eq!(more, cohort(7, "25%"), "the same people, and more");
        let mut out = Vec::new();
        more.encode(&mut out);
        let mut reader = Reader::new(&out);
        assert_eq!(Cohort::decode(&mut reader), Ok(more));
        assert!(reader.finish().is_ok());
    }

    proptest! {
        #[test]
        fn nobody_goes_back_as_more_get_it(
            name in prop::collection::vec(any::<u8>(), 0..32),
            turn: u64,
            shares in [0_u16..=100, 0_u16..=100],
        ) {
            let [one, other] = shares.map(|share| format!("{share}%").parse::<Share>().unwrap());
            let (few, more) = (one.min(other), one.max(other));
            let cohort = Cohort::new(turn, few);
            let person = Person::named(&name);
            prop_assert!(
                !cohort.holds(person) || cohort.widened(more).holds(person)
            );
        }
    }
}
