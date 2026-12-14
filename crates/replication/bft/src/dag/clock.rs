//! The time of a ledger height, from the clocks of the members whose
//! blocks its leader block refers to.

use oleaph_consensus::Tolerance;

use crate::view::Time;

/// The time of the height after one of time `before`, which a leader
/// block commits that refers to blocks made at `proposed`, one of each
/// author, of the round before it.
///
/// It is the time with as many of `proposed` before it as members may be
/// faulty: of a quorum's times, at least one honest member's is no later
/// and at least one's no earlier, so that faulty clocks move it neither
/// before every honest clock nor past them all. It is never before
/// `before`: a ledger's time does not run back. Fewer times than a faulty
/// member more leave it at `before`.
#[must_use]
pub fn stamp(before: Time, proposed: impl IntoIterator<Item = Time>, tolerance: Tolerance) -> Time {
    let mut times: Vec<Time> = proposed.into_iter().collect();
    times.sort_unstable();
    times
        .get(tolerance.faults())
        .map_or(before, |median| before.max(*median))
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::Tolerance;
    use proptest::prelude::*;

    use super::stamp;
    use crate::view::Time;

    fn times(nanos: &[u64]) -> Vec<Time> {
        nanos.iter().copied().map(Time::new).collect()
    }

    #[test]
    fn a_faulty_clock_moves_the_time_past_no_honest_one() {
        let four = Tolerance::of(4).unwrap();
        assert_eq!(
            stamp(Time::ZERO, times(&[30, 10, 20]), four),
            Time::new(20),
            "the second of three, in order"
        );
        assert_eq!(
            stamp(Time::ZERO, times(&[u64::MAX, 10, 20]), four),
            Time::new(20),
            "one far ahead"
        );
        assert_eq!(
            stamp(Time::ZERO, times(&[0, 10, 20]), four),
            Time::new(10),
            "one far behind"
        );
        assert_eq!(
            stamp(Time::new(15), times(&[0, 10, 20]), four),
            Time::new(15),
            "never before the height before"
        );
        assert_eq!(
            stamp(Time::new(5), times(&[9]), four),
            Time::new(5),
            "one time alone may be a faulty member's"
        );
        let seven = Tolerance::of(7).unwrap();
        assert_eq!(
            stamp(Time::ZERO, times(&[50, 40, 30, 20, 10]), seven),
            Time::new(30),
            "the third of five, with two faults"
        );
    }

    proptest! {
        /// With a quorum's times of which at most `f` are the faulty
        /// members', the time is within the honest members' clocks, or
        /// the time of the height before if that is later.
        #[test]
        fn the_time_is_within_the_honest_clocks(
            honest in proptest::collection::vec(any::<u64>(), 3..=5),
            faulty in proptest::collection::vec(any::<u64>(), 0..=2),
            before in any::<u64>(),
        ) {
            let seven = Tolerance::of(7).unwrap();
            let all = honest.iter().chain(&faulty).copied().map(Time::new);
            let time = stamp(Time::new(before), all, seven);
            let earliest = honest.iter().copied().min().unwrap_or_default();
            let latest = honest.iter().copied().max().unwrap_or_default();
            prop_assert!(time >= Time::new(before));
            prop_assert!(time >= Time::new(earliest));
            prop_assert!(time <= Time::new(latest.max(before)));
        }
    }
}
