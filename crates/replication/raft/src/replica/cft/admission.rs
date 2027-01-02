//! When a leader whose disk is behind, or a quorum's, takes the next command.

use std::num::NonZeroU64;
use std::time::Duration;

use parking_lot::Mutex;

use crate::proposal::Proposal;

/// The longest a command waits: whoever sent it gives up on it after a while, so
/// it is taken then all the same.
const LONGEST: Duration = Duration::from_secs(1);

/// A leader's commands, one after another as its replica
/// [allows](oleaph_cft::Handle::allowed).
#[derive(Debug, Default)]
pub(super) struct Admitting {
    /// When the next is taken, on the replica's clock.
    next: Mutex<Duration>,
}

impl Admitting {
    /// How long `proposal`, which came at `now`, waits, if it does, where the
    /// replica takes `allowed` bytes a second, if that is bounded. What others
    /// wait for does not wait.
    pub(super) fn wait(
        &self,
        now: Duration,
        proposal: &Proposal,
        allowed: Option<NonZeroU64>,
    ) -> Option<Duration> {
        let load = proposal.load().filter(|_| !proposal.releases());
        let (bytes, _) = load?;
        Some(self.after(now, bytes, allowed)).filter(|wait| !wait.is_zero())
    }

    /// How long a command of `bytes` waits.
    fn after(&self, now: Duration, bytes: usize, allowed: Option<NonZeroU64>) -> Duration {
        let Some(allowed) = allowed else {
            return Duration::ZERO;
        };
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let nanos = bytes
            .saturating_mul(1_000_000_000)
            .div_euclid(allowed.get());
        let mut next = self.next.lock();
        // Time it let pass does not count, nor does a queue that no one waits in
        // any more.
        let at = (*next).clamp(now, now.saturating_add(LONGEST));
        *next = at.saturating_add(Duration::from_nanos(nanos));
        drop(next);
        at.saturating_sub(now)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::time::Duration;

    use oleaph_storage::{Command, Deadline, WriteBatch};

    use super::{Admitting, LONGEST};
    use crate::proposal::Proposal;

    #[test]
    fn what_others_wait_for_does_not_wait() {
        let admitting = Admitting::default();
        let proposed = |command| Proposal::new(command, Deadline::ZERO).unwrap();
        let write = proposed(Command::Kv(WriteBatch::new().put("k", "v")));
        let tick = proposed(Command::Tick);
        let wait = |proposal| admitting.wait(Duration::ZERO, proposal, NonZeroU64::new(1));
        assert_eq!(wait(&write), None, "nothing was before it");
        assert_eq!(wait(&write), Some(LONGEST));
        assert_eq!(wait(&tick), None);
        assert_eq!(admitting.wait(Duration::ZERO, &write, None), None);
    }

    #[test]
    fn commands_are_taken_as_fast_as_allowed() {
        let admitting = Admitting::default();
        let at = Duration::from_millis;
        let allowed = NonZeroU64::new(1000);
        let wait = |now, bytes| admitting.after(at(now), bytes, allowed);
        assert_eq!(wait(5_000, 100), at(0), "nothing was before it");
        assert_eq!(wait(5_000, 200), at(100));
        assert_eq!(wait(5_050, 50), at(250), "after both");
        assert_eq!(wait(9_000, 100), at(0), "time passed");
        assert_eq!(admitting.after(at(9_000), 1 << 30, None), at(0), "no bound");
        assert_eq!(wait(9_000, 100), at(100), "which counts for nothing");
    }

    #[test]
    fn no_command_waits_longer_than_its_sender_might() {
        let admitting = Admitting::default();
        let allowed = NonZeroU64::new(1);
        let waits = [(); 3].map(|()| admitting.after(Duration::ZERO, 100, allowed));
        assert_eq!(waits, [Duration::ZERO, LONGEST, LONGEST]);
    }
}
