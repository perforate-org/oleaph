//! How busy a shard is, as its leader sees it: how many reads and writes
//! it answers each second, how many bytes the writes carry, and where
//! the shard would split so that its requests fall evenly on both sides.
//!
//! Counting is cheap and a little loose: each request adds to the count
//! of its second with atomic adds, and a request that lands as its second
//! begins may be lost to the reset. One request in [`SAMPLED`] also
//! offers its keys as a place to split, in the manner of `CockroachDB`'s
//! load-based splitting: up to [`CANDIDATES`] keys sampled from the
//! requests, each counting how many later requests fell wholly before
//! it, wholly from it on, or across it.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use oleaph_storage::{Reach, Span, group};
use parking_lot::Mutex;

/// How many seconds a rate is averaged over, and how long a sample of
/// places to split runs before it is judged.
const WINDOW: u64 = 10;

/// One request in this many offers its keys as a place to split.
const SAMPLED: u64 = 8;

/// How many places to split a sample keeps.
const CANDIDATES: usize = 20;

/// The seconds a load keeps counts of: a window's, and the one under way.
const SECONDS: usize = 11;

/// How busy one shard is.
#[derive(Debug)]
pub struct Load {
    started: Instant,
    seconds: [Second; SECONDS],
    /// How many requests came, to pick each [`SAMPLED`]th.
    requests: AtomicU64,
    sample: Mutex<Samples>,
}

/// What one second counted.
#[derive(Debug, Default)]
struct Second {
    /// The second counted, plus one: 0 before any.
    stamp: AtomicU64,
    reads: AtomicU64,
    writes: AtomicU64,
    bytes: AtomicU64,
}

/// A request, as [`Load`] counts it.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Read,
    Write(u64),
}

/// The requests a shard answered each second, averaged over the last
/// ten seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rate {
    reads: u64,
    writes: u64,
    bytes: u64,
}

impl Rate {
    /// `reads`, `writes` and `bytes` written a second.
    #[must_use]
    pub const fn new(reads: u64, writes: u64, bytes: u64) -> Self {
        Self {
            reads,
            writes,
            bytes,
        }
    }

    /// How much work it makes a leader do, in reads a second: a write
    /// counts as four, as [`Heat::DEFAULT`] lets a shard take four times
    /// as many reads as writes before it splits.
    #[must_use]
    pub const fn weight(self) -> u64 {
        self.writes.saturating_mul(4).saturating_add(self.reads)
    }

    /// Reads a second.
    #[must_use]
    pub const fn reads(&self) -> u64 {
        self.reads
    }

    /// Writes a second.
    #[must_use]
    pub const fn writes(&self) -> u64 {
        self.writes
    }

    /// Bytes the writes carried a second.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// A key the shard might split at, and how the sampled requests since it
/// was sampled fell around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    key: Vec<u8>,
    before: u64,
    after: u64,
    across: u64,
}

impl Candidate {
    /// The key the right half would start at.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Requests wholly before the key.
    #[must_use]
    pub const fn before(&self) -> u64 {
        self.before
    }

    /// Requests wholly at or after the key.
    #[must_use]
    pub const fn after(&self) -> u64 {
        self.after
    }

    /// Requests on keys on both sides of it, which a split would make
    /// span two shards.
    #[must_use]
    pub const fn across(&self) -> u64 {
        self.across
    }

    /// How far a split here is from even, and how many requests it would
    /// split: the lower, the better.
    const fn cost(&self) -> u64 {
        self.before.abs_diff(self.after).saturating_add(self.across)
    }

    /// Counts `reach` against the key.
    fn count(&mut self, reach: Reach<'_>) {
        let side = if reach.last() < self.key.as_slice() {
            &mut self.before
        } else if reach.first() >= self.key.as_slice() {
            &mut self.after
        } else {
            &mut self.across
        };
        *side = side.saturating_add(1);
    }
}

/// The places to split the sampled requests of one window offered, and
/// those of the window before, once judged.
#[derive(Debug, Default)]
struct Samples {
    /// The window being sampled.
    window: u64,
    /// How many requests offered a key in it.
    offered: u64,
    candidates: Vec<Candidate>,
    /// The candidates of the window before, complete.
    judged: Vec<Candidate>,
    /// State of the generator that picks which candidate a new key
    /// replaces.
    random: u64,
}

impl Samples {
    /// Takes a sampled request on `reach`, in `window`.
    fn take(&mut self, window: u64, reach: Reach<'_>) {
        if window != self.window {
            // The window that ended is judged only if it was the last one.
            let ended = std::mem::take(&mut self.candidates);
            self.judged = if window == self.window.saturating_add(1) {
                ended
            } else {
                Vec::new()
            };
            self.window = window;
            self.offered = 0;
        }
        for candidate in &mut self.candidates {
            candidate.count(reach);
        }
        self.offered = self.offered.saturating_add(1);
        let key = splittable(reach.first()).to_vec();
        let candidate = Candidate {
            key,
            before: 0,
            after: 0,
            across: 0,
        };
        if self.candidates.len() < CANDIDATES {
            self.candidates.push(candidate);
            return;
        }
        // Reservoir sampling: the new key stays with the chance it would
        // have had among every key offered.
        let pick = self.next().checked_rem(self.offered);
        if let Some(slot) = pick
            .and_then(|pick| usize::try_from(pick).ok())
            .and_then(|pick| self.candidates.get_mut(pick))
        {
            *slot = candidate;
        }
    }

    /// The judged candidate whose sides came closest to even with the
    /// fewest requests across, among those with requests on both sides.
    fn split(&self) -> Option<Candidate> {
        self.judged
            .iter()
            .filter(|candidate| candidate.before > 0 && candidate.after > 0)
            .min_by_key(|candidate| candidate.cost())
            .cloned()
    }

    /// The next number of a xorshift generator.
    const fn next(&mut self) -> u64 {
        let mut x = if self.random == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            self.random
        };
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.random = x;
        x
    }
}

/// Where a shard holding `key` could split so that the right half starts
/// at or before it: the start of its group of keys, such as a Redis key's
/// slot, or the key itself.
fn splittable(key: &[u8]) -> &[u8] {
    group::start(key).unwrap_or(key)
}

impl Load {
    /// Nothing counted yet; seconds count from `started`.
    #[must_use]
    pub fn new(started: Instant) -> Self {
        Self {
            started,
            seconds: Default::default(),
            requests: AtomicU64::new(0),
            sample: Mutex::new(Samples::default()),
        }
    }

    /// Counts a read the shard answered at `now`, on keys from `reach`'s
    /// first to its last, if it tells them.
    pub fn read(&self, now: Instant, reach: Option<Reach<'_>>) {
        self.note(now, Kind::Read, reach);
    }

    /// Counts a write of about `bytes` the shard took at `now`, on keys
    /// from `reach`'s first to its last, if it tells them.
    pub fn wrote(&self, now: Instant, bytes: usize, reach: Option<Reach<'_>>) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.note(now, Kind::Write(bytes), reach);
    }

    fn note(&self, now: Instant, kind: Kind, reach: Option<Reach<'_>>) {
        let second = self.second(now);
        if let Some(counted) = self.counted(second) {
            let _before = match kind {
                Kind::Read => counted.reads.fetch_add(1, Ordering::Relaxed),
                Kind::Write(bytes) => {
                    let _bytes = counted.bytes.fetch_add(bytes, Ordering::Relaxed);
                    counted.writes.fetch_add(1, Ordering::Relaxed)
                }
            };
        }
        let Some(reach) = reach else {
            return;
        };
        if self
            .requests
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(SAMPLED)
        {
            self.sample.lock().take(second.div_euclid(WINDOW), reach);
        }
    }

    /// The second `now` falls in, counted from when the load started.
    fn second(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_secs()
    }

    /// The counts of `second`, emptied first if they held another's.
    fn counted(&self, second: u64) -> Option<&Second> {
        let counted = self.slot(second)?;
        let stamp = second.saturating_add(1);
        let held = counted.stamp.load(Ordering::Acquire);
        if held != stamp
            && counted
                .stamp
                .compare_exchange(held, stamp, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            counted.reads.store(0, Ordering::Relaxed);
            counted.writes.store(0, Ordering::Relaxed);
            counted.bytes.store(0, Ordering::Relaxed);
        }
        Some(counted)
    }

    /// Where `second` is counted.
    fn slot(&self, second: u64) -> Option<&Second> {
        let at = usize::try_from(second).ok()?.checked_rem(SECONDS)?;
        self.seconds.get(at)
    }

    /// The requests a second over the ten whole seconds before `now`.
    #[must_use]
    pub fn rate(&self, now: Instant) -> Rate {
        let second = self.second(now);
        let mut sum = Rate::default();
        for past in second.saturating_sub(WINDOW)..second {
            let Some(counted) = self.slot(past) else {
                continue;
            };
            if counted.stamp.load(Ordering::Acquire) != past.saturating_add(1) {
                continue;
            }
            sum.reads = sum
                .reads
                .saturating_add(counted.reads.load(Ordering::Relaxed));
            sum.writes = sum
                .writes
                .saturating_add(counted.writes.load(Ordering::Relaxed));
            sum.bytes = sum
                .bytes
                .saturating_add(counted.bytes.load(Ordering::Relaxed));
        }
        Rate {
            reads: sum.reads.div_euclid(WINDOW),
            writes: sum.writes.div_euclid(WINDOW),
            bytes: sum.bytes.div_euclid(WINDOW),
        }
    }

    /// Where the requests of the last whole sampled window would have the
    /// shard split: the candidate whose sides came closest to even with
    /// the fewest requests across, among those with requests on both
    /// sides. `None` when no candidate has, as when every request falls
    /// on one key or one group of keys.
    #[must_use]
    pub fn split(&self) -> Option<Candidate> {
        self.sample.lock().split()
    }

    /// How busy the shard is at `now`, and where it would split.
    #[must_use]
    pub fn busy(&self, now: Instant) -> Busy {
        Busy {
            rate: self.rate(now),
            split: self.split(),
        }
    }
}

/// How busy a shard is, and where it would split: what [`Load::busy`]
/// tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    rate: Rate,
    split: Option<Candidate>,
}

impl Busy {
    /// The requests a second, as [`Load::rate`] counts them.
    #[must_use]
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// Where it would split, as [`Load::split`] tells.
    #[must_use]
    pub const fn split(&self) -> Option<&Candidate> {
        self.split.as_ref()
    }

    /// Where the shard, which holds `span`, should split now: at its
    /// candidate, once it is busier than `heat` lets it be, and no more
    /// than four in five of the sampled requests would fall on one side. A
    /// shard whose requests stay on one side, a hot key, gains nothing
    /// from a split there. A candidate sampled before an earlier split may
    /// fall outside `span`, or at its start, where it splits nothing.
    #[must_use]
    pub fn split_at(&self, heat: Heat, span: &Span) -> Option<&[u8]> {
        let hot = self.rate.writes >= heat.writes.get() || self.rate.reads >= heat.reads.get();
        let candidate = self.split.as_ref().filter(|_| hot)?;
        let all = candidate
            .before
            .saturating_add(candidate.after)
            .saturating_add(candidate.across);
        let side = candidate.before.max(candidate.after);
        let at = candidate.key.as_slice();
        let inside = span.contains(at) && at != span.start();
        (inside && side.saturating_mul(LOPSIDED_OF) <= all.saturating_mul(LOPSIDED)).then_some(at)
    }
}

/// At most [`LOPSIDED`] in [`LOPSIDED_OF`] of a split's requests on one
/// side.
const LOPSIDED: u64 = 4;
const LOPSIDED_OF: u64 = 5;

/// How busy a shard may be before it splits: writes or reads a second,
/// over the ten seconds its [`Load`] averages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Heat {
    writes: NonZeroU64,
    reads: NonZeroU64,
}

impl Heat {
    /// 5000 writes or 20 000 reads a second: a leader applies about 50 000
    /// writes a second, so a shard this busy takes a tenth of what one
    /// leader can, and splitting it lets another leader take half.
    pub const DEFAULT: Self = match (NonZeroU64::new(5000), NonZeroU64::new(20_000)) {
        (Some(writes), Some(reads)) => Self { writes, reads },
        _ => Self {
            writes: NonZeroU64::MIN,
            reads: NonZeroU64::MIN,
        },
    };

    /// A shard splits at `writes` or `reads` a second.
    #[must_use]
    pub const fn new(writes: NonZeroU64, reads: NonZeroU64) -> Self {
        Self { writes, reads }
    }
}

impl Default for Heat {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests;
