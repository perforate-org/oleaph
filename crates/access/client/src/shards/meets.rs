//! When a client last numbered a vertex as others did.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use oleaph_storage::{Abort, Deadline, Settling};

/// How long the calls of a client spread their vertices after one of them
/// met another's.
const SPREAD: Duration = Duration::from_secs(1);

/// When a call of a client was last outrun by another.
///
/// Of the calls that number a vertex of the same partition at the same
/// moment one goes on, and the others run again. While none does so, their
/// vertices share a few partitions, as their edges take the least memory
/// there; and for a while after, they are spread over more from the first,
/// so that not every call runs twice.
#[derive(Debug, Default)]
pub(crate) struct Meets {
    /// Until when vertices are spread, in nanoseconds of the clock that
    /// coordinators share.
    until: AtomicU64,
}

impl Meets {
    /// As [`Shards::settling`](super::Shards::settling), `now`.
    pub(crate) fn settling(&self, now: Deadline, refused: Option<(Settling, &Abort)>) -> Settling {
        let settling = Settling::after(refused);
        match settling {
            Settling::Around => self.spread(now),
            Settling::Beside if self.is_spread(now) => return Settling::Apart,
            Settling::Beside | Settling::Apart => {}
        }
        settling
    }

    /// Whether vertices are spread `now`.
    fn is_spread(&self, now: Deadline) -> bool {
        now.nanos() < self.until.load(Ordering::Relaxed)
    }

    /// Has them be, for a while from `now` on.
    fn spread(&self, now: Deadline) {
        self.until
            .store(now.after(SPREAD).nanos(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertices_are_spread_for_a_while_after_a_call_was_outrun() {
        let meets = Meets::default();
        let first = |millis| meets.settling(Deadline::from_millis(millis), None);
        let after = |abort| {
            let refused = Some((Settling::Beside, &abort));
            meets.settling(Deadline::from_millis(5000), refused)
        };
        assert_eq!(first(5000), Settling::Beside, "none was");
        assert_eq!(after(Abort::Reinstalled), Settling::Beside);
        assert_eq!(first(5000), Settling::Beside, "that is no vertex's");
        assert_eq!(after(Abort::Redrawn), Settling::Around, "the one outrun");
        assert_eq!(first(5999), Settling::Apart, "those after it");
        assert_eq!(first(6000), Settling::Beside, "none met since");
    }
}
