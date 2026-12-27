//! How often a command is tried, and how long it waits in between.

use std::iter::{Successors, Take, successors};
use std::time::Duration;

/// How many times a command is tried before it gives up: a shard that
/// split, a lock in the way, or, for a change, a write that came first.
/// With the pauses between, about nine seconds.
pub(crate) const TRIES: usize = 96;

/// How long a command waits before it tries again, at first; each try
/// doubles it, up to [`MOST_PAUSE`].
pub(crate) const FIRST_PAUSE: Duration = Duration::from_millis(1);

/// The longest a command waits before it tries again: a shard that split
/// is read from its new half soon after the half can answer, not a pause
/// as long as all the tries before it later.
pub(crate) const MOST_PAUSE: Duration = Duration::from_millis(100);

/// The pauses between the tries of one command, each twice the last up
/// to [`MOST_PAUSE`]: one fewer than the tries. A command stops trying when they run out,
/// so the bound lies in the iterator, not in a test a change could flip.
pub(crate) type Pauses = Take<Successors<Duration, fn(&Duration) -> Option<Duration>>>;

/// The pauses of a new command.
pub(crate) fn pauses() -> Pauses {
    let doubled: fn(&Duration) -> Option<Duration> =
        |pause| Some(pause.saturating_mul(2).min(MOST_PAUSE));
    successors(Some(FIRST_PAUSE), doubled).take(TRIES.saturating_sub(1))
}
