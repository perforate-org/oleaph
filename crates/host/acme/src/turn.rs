//! Whose turn it is to have a certificate made, among those that share the
//! [`Records`](crate::Records).

use std::time::{Duration, SystemTime};

/// How long a turn lasts that its holder does not [prolong](Turn::prolonged):
/// for so long nobody else goes on where one stopped half way.
const HELD: Duration = Duration::from_secs(30);
/// How often a holder does.
pub(crate) const PROLONG_EVERY: Duration = Duration::from_secs(10);
/// How long nobody has a turn after the authority refused, at first: doubled
/// each time, so that they are fewer than the five an hour that Let's Encrypt
/// lets fail for a name.
const PAUSE: Duration = Duration::from_secs(300);
/// How long at the most: an hour.
const LONGEST_PAUSE: Duration = Duration::from_secs(3600);

/// The last turn at a name that did not end in a certificate, or has not yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Turn {
    /// Whose it is: nobody's once the authority refused.
    holder: Option<u64>,
    /// Until when nobody else has one.
    until: SystemTime,
    /// How many times in a row the authority refused.
    refused: u32,
}

/// What became of whoever wanted a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// It has it.
    Had(Turn),
    /// Another has it now.
    Others,
    /// The authority refused a moment ago.
    Refused,
}

impl Turn {
    /// What becomes of `me`, who wants a turn `now`, after `last`.
    pub(crate) fn after(last: Option<Self>, me: u64, now: SystemTime) -> Wanted {
        if let Some(last) = last
            && now < last.until
            // A clock that was set back does not keep all out for longer.
            && last.until <= after(now, LONGEST_PAUSE)
        {
            return match last.holder {
                Some(_) => Wanted::Others,
                None => Wanted::Refused,
            };
        }
        Wanted::Had(Self {
            holder: Some(me),
            until: after(now, HELD),
            refused: last.map_or(0, |last| last.refused),
        })
    }

    /// Whether it is of the same holder as `other`.
    pub(crate) fn is_of(self, other: Self) -> bool {
        self.holder == other.holder
    }

    /// The same, held on to `now`.
    pub(crate) fn prolonged(self, now: SystemTime) -> Self {
        let until = after(now, HELD);
        Self { until, ..self }
    }

    /// What is left of it once the authority refused `now`.
    pub(crate) fn refused(self, now: SystemTime) -> Self {
        let pause = PAUSE.saturating_mul(2_u32.saturating_pow(self.refused));
        Self {
            holder: None,
            until: after(now, pause.min(LONGEST_PAUSE)),
            refused: self.refused.saturating_add(1),
        }
    }

    /// Whether the authority took all that it was asked before.
    pub(crate) const fn is_first(self) -> bool {
        self.refused == 0
    }

    /// The one that `said` says, as [`Turn::said`] has it.
    pub(crate) fn read(said: &[u8]) -> Option<Self> {
        let mut words = std::str::from_utf8(said).ok()?.split(' ');
        let holder = match words.next()? {
            NOBODY => None,
            holder => Some(holder.parse().ok()?),
        };
        let until = Duration::from_millis(words.next()?.parse().ok()?);
        let refused = words.next()?.parse().ok()?;
        Some(Self {
            holder,
            until: SystemTime::UNIX_EPOCH.checked_add(until)?,
            refused,
        })
    }

    /// Its holder, the millisecond until which it lasts and how many times
    /// the authority refused.
    pub(crate) fn said(self) -> Vec<u8> {
        let until = self.until.duration_since(SystemTime::UNIX_EPOCH);
        let until = until.unwrap_or_default().as_millis();
        let holder = self.holder.map(|holder| holder.to_string());
        let holder = holder.as_deref().unwrap_or(NOBODY);
        format!("{holder} {until} {}", self.refused).into_bytes()
    }
}

/// What a turn says that nobody holds.
const NOBODY: &str = "refused";

/// The moment `long` after `now`.
fn after(now: SystemTime, long: Duration) -> SystemTime {
    now.checked_add(long).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::{HELD, Turn, Wanted};

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH
            .checked_add(
                Duration::from_secs(1_000_000).saturating_add(Duration::from_secs(seconds)),
            )
            .unwrap()
    }

    fn had(last: Option<Turn>, me: u64, now: SystemTime) -> Turn {
        let Wanted::Had(turn) = Turn::after(last, me, now) else {
            panic!("the turn of another");
        };
        turn
    }

    #[test]
    fn one_has_the_turn_until_it_stops_holding_on() {
        let first = had(None, 1, at(0));
        assert!(first.is_first());
        let held = HELD.as_secs();
        let nearly = at(held - 1);
        assert_eq!(Turn::after(Some(first), 2, nearly), Wanted::Others);
        let prolonged = first.prolonged(nearly);
        assert!(prolonged.is_of(first));
        assert_eq!(Turn::after(Some(prolonged), 2, at(held)), Wanted::Others);
        let second = had(Some(prolonged), 2, at(2 * held - 1));
        assert!(!second.is_of(first));
        // The clock was set back.
        let ahead = first.prolonged(at(1_000_000));
        assert!(!had(Some(ahead), 2, at(0)).is_of(first));
    }

    //= docs/https.md#certificates-from-an-authority
    //# the node asks it again in 5 minutes, and then after ever longer, up to
    //# an hour
    #[test]
    fn each_refusal_makes_the_next_turn_wait_longer() {
        let mut now = at(0);
        let mut turn = had(None, 1, now);
        for pause in [5, 10, 20, 40, 60, 60].map(|minutes| Duration::from_secs(minutes * 60)) {
            let refused = turn.refused(now);
            let nearly = now + pause - Duration::from_secs(1);
            assert_eq!(Turn::after(Some(refused), 1, nearly), Wanted::Refused);
            now += pause;
            turn = had(Some(refused), 1, now);
            assert!(!turn.is_first());
        }
        turn.refused = 40;
        let refused = turn.refused(now);
        assert_eq!(refused.until, now + Duration::from_secs(60 * 60));
        assert_eq!(Turn::after(Some(refused), 1, now), Wanted::Refused);
    }

    #[test]
    fn a_turn_reads_as_it_was_said() {
        let first = had(None, u64::MAX, at(7));
        for turn in [first, first.refused(at(9))] {
            assert_eq!(Turn::read(&turn.said()), Some(turn));
        }
        for said in ["", "7", "7 8", "x 8 0", "7 x 0", "7 8 x", "refused 8"] {
            assert_eq!(Turn::read(said.as_bytes()), None, "{said}");
        }
    }
}
