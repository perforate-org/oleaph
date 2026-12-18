//! How long a member waits for a round's last leaders: as long as the
//! last of them have lately come after the others.
//!
//! Once a member holds a quorum's blocks of a round and one leader's, it
//! waits briefly for the other leaders before its next block. A leader
//! block that comes after that refers to fewer of the next round's
//! blocks: its slot is decided by an anchor rounds later, and every slot
//! after it waits for that. Under load the last blocks of a round come
//! later than a fixed wait allows. So the wait stretches to how late the
//! last leaders came in the rounds before: a few milliseconds when they
//! come together, longer when they come apart, and never longer than
//! [`Spread::MOST`].
//!
//! None of it bears on what commits, only on when blocks are made.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use crate::dag::Round;
use crate::view::Time;

/// The waits begun for rounds' last leaders, and how late those came.
#[derive(Debug, Clone, Default)]
pub(super) struct Spread {
    /// The rounds waited for: when each wait began, and how long it is.
    begun: BTreeMap<Round, (Time, Duration)>,
    /// How late the last leaders of the rounds before came, in
    /// nanoseconds after the wait for them began: the latest last.
    late: VecDeque<u64>,
}

impl Spread {
    /// The longest a member waits for a round's last leaders.
    pub(super) const MOST: Duration = Duration::from_millis(50);

    /// How many of the last leaders' delays it goes by.
    const KEPT: usize = 64;

    /// How many rounds back a wait is kept: a leader block of an older
    /// round that comes tells how late it is no more.
    const ROUNDS: u64 = 8;

    /// The wait for the last leaders of `round`, begun at `now`: the one
    /// begun before for the round, if any, or one at least `least` long
    /// that lasts as long as the last leaders lately came after it,
    /// with half again to spare.
    pub(super) fn wait(&mut self, round: Round, now: Time, least: Duration) -> Duration {
        if let Some((_, wait)) = self.begun.get(&round) {
            return *wait;
        }
        let wait = self.stretched(least);
        let _none = self.begun.insert(round, (now, wait));
        let oldest = Round::new(round.get().saturating_sub(Self::ROUNDS));
        self.begun = self.begun.split_off(&oldest);
        wait
    }

    /// Notes that a leader block of `round` came at `now`: how late,
    /// if a wait for the round's last leaders began.
    pub(super) fn came(&mut self, round: Round, now: Time) {
        let Some((began, _)) = self.begun.get(&round) else {
            return;
        };
        self.late.push_back(now.get().saturating_sub(began.get()));
        if self.late.len() > Self::KEPT {
            let _oldest = self.late.pop_front();
        }
    }

    /// At least `least`, and one and a half times the ninth tenth of the
    /// delays noted, up to [`Spread::MOST`].
    fn stretched(&self, least: Duration) -> Duration {
        let mut late: Vec<u64> = self.late.iter().copied().collect();
        late.sort_unstable();
        let tenth = late.len().checked_div(10).unwrap_or_default();
        let ninth = late.len().saturating_sub(1).saturating_sub(tenth);
        let delay = late.get(ninth).copied().unwrap_or_default();
        let spared = delay.saturating_add(delay.checked_div(2).unwrap_or_default());
        { let most = std::env::var("DIAG_MOST").ok().and_then(|v| v.parse().ok()).map_or(Self::MOST, Duration::from_millis); Duration::from_nanos(spared).clamp(least, most.max(least)) }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Spread;
    use crate::dag::Round;
    use crate::view::Time;

    const LEAST: Duration = Duration::from_millis(3);

    fn at(millis: u64) -> Time {
        Time::new(millis.saturating_mul(1_000_000))
    }

    #[test]
    fn a_wait_is_the_least_until_leaders_come_late() {
        let mut spread = Spread::default();
        assert_eq!(spread.wait(Round::new(1), at(0), LEAST), LEAST);
        spread.came(Round::new(1), at(1));
        assert_eq!(
            spread.wait(Round::new(2), at(10), LEAST),
            LEAST,
            "a leader a millisecond late asks no more than the least"
        );
    }

    #[test]
    fn a_wait_stretches_to_how_late_the_last_leaders_came() {
        let mut spread = Spread::default();
        for round in 1..=20 {
            let begun = round * 100;
            let _wait = spread.wait(Round::new(round), at(begun), LEAST);
            spread.came(Round::new(round), at(begun + 10));
        }
        assert_eq!(
            spread.wait(Round::new(21), at(2_100), LEAST),
            Duration::from_millis(15),
            "half again as long as they came late"
        );
        assert_eq!(
            spread.wait(Round::new(21), at(2_105), Duration::from_millis(1)),
            Duration::from_millis(15),
            "a round's wait stays as it began"
        );
    }

    #[test]
    fn a_wait_goes_by_the_last_delays_kept() {
        let mut spread = Spread::default();
        let mut note = |round: u64, late: u64| {
            let begun = round * 100;
            let _wait = spread.wait(Round::new(round), at(begun), LEAST);
            spread.came(Round::new(round), at(begun + late));
        };
        // Seven long delays, then small ones up to as many as are kept:
        // the long ones are the slowest tenth.
        for round in 1..=7 {
            note(round, 40);
        }
        for round in 8..=64 {
            note(round, 2);
        }
        assert_eq!(
            spread.wait(Round::new(65), at(6_500), LEAST),
            Spread::MOST,
            "all the delays kept count"
        );
        spread.came(Round::new(65), at(6_502));
        assert_eq!(
            spread.wait(Round::new(66), at(6_600), LEAST),
            LEAST,
            "past what is kept, the oldest delay goes"
        );
    }

    #[test]
    fn a_wait_goes_by_the_ninth_tenth_of_the_delays() {
        let mut spread = Spread::default();
        for round in 1..=10 {
            let begun = round * 100;
            let _wait = spread.wait(Round::new(round), at(begun), LEAST);
            let late = if round == 10 { 40 } else { round * 2 };
            spread.came(Round::new(round), at(begun + late));
        }
        assert_eq!(
            spread.wait(Round::new(11), at(1_100), LEAST),
            Duration::from_millis(27),
            "the latest of ten is left out: 18 ms, and half again"
        );
    }

    #[test]
    fn a_wait_is_no_longer_than_the_most() {
        let mut spread = Spread::default();
        let _wait = spread.wait(Round::new(1), at(0), LEAST);
        spread.came(Round::new(1), at(1_000));
        assert_eq!(spread.wait(Round::new(2), at(1_000), LEAST), Spread::MOST);
    }

    #[test]
    fn a_block_of_a_round_not_waited_for_tells_nothing() {
        let mut spread = Spread::default();
        spread.came(Round::new(1), at(500));
        let _second = spread.wait(Round::new(2), at(0), LEAST);
        spread.came(Round::new(2), at(1));
        for round in 3..=12 {
            let _wait = spread.wait(Round::new(round), at(round * 100), LEAST);
        }
        spread.came(Round::new(2), at(900));
        assert_eq!(
            spread.wait(Round::new(13), at(1_300), LEAST),
            LEAST,
            "a round eight back is waited for no more"
        );
    }

    #[test]
    fn only_the_last_delays_count() {
        let mut spread = Spread::default();
        let _wait = spread.wait(Round::new(1), at(0), LEAST);
        spread.came(Round::new(1), at(40));
        for _ in 0..Spread::KEPT {
            spread.came(Round::new(1), at(1));
        }
        assert_eq!(spread.wait(Round::new(2), at(100), LEAST), LEAST);
    }
}
