//! When a replica compacts its log.

use std::time::Duration;

use crate::core::Time;
use crate::position::Index;

/// How long after it last asked for chunks of an image a replica is still
/// taken to fetch it, in milliseconds: it asks again well before.
pub(super) const FETCHES: u64 = 2_000;

/// Of how many parts the bytes of the last image take the commands since must
/// come to one, for the next to be taken because they took long to apply: a
/// replica writes at most this many times what it is told.
const PARTS: u64 = 8;

/// A replica's [`Compaction`], and what came since its last image.
#[derive(Debug, Clone)]
pub(super) struct Backlog {
    compaction: Compaction,
    since: Commands,
    /// What it applied since it began the image it is taking, which that
    /// image lacks.
    beyond: Commands,
    /// Until when another replica is taken to fetch its image, which asked
    /// for chunks of it last.
    waits: Option<Time>,
}

/// Commands a replica applied.
#[derive(Debug, Clone, Copy)]
struct Commands {
    /// How many bytes they take.
    logged: u64,
    /// How long it took to apply them, in milliseconds: about as long as a
    /// replica that starts again takes to come by its state.
    spent: u64,
}

impl Commands {
    const NONE: Self = Self {
        logged: 0,
        spent: 0,
    };

    /// These, and one of `length` bytes.
    const fn applied(self, length: u64) -> Self {
        let logged = self.logged.saturating_add(length);
        Self { logged, ..self }
    }

    /// These, some of which took `spent` milliseconds more.
    const fn took(self, spent: u64) -> Self {
        let spent = self.spent.saturating_add(spent);
        Self { spent, ..self }
    }
}

impl Backlog {
    pub(super) const fn new(compaction: Compaction) -> Self {
        Self {
            compaction,
            since: Commands::NONE,
            beyond: Commands::NONE,
            waits: None,
        }
    }

    /// The replica applied `command`.
    pub(super) fn applied(&mut self, command: &[u8]) {
        let length = u64::try_from(command.len()).unwrap_or(u64::MAX);
        self.since = self.since.applied(length);
        self.beyond = self.beyond.applied(length);
    }

    /// It applied some from `since` until `now`.
    pub(super) const fn spent(&mut self, since: Time, now: Time) {
        let spent = now.since(since);
        self.since = self.since.took(spent);
        self.beyond = self.beyond.took(spent);
    }

    /// It began to take an image of every command it applied, and applies
    /// others until it has it.
    pub(super) const fn imaging(&mut self) {
        self.beyond = Commands::NONE;
    }

    /// It has the image it began last.
    pub(super) const fn imaged(&mut self) {
        self.since = self.beyond;
    }

    /// It holds an image of another replica in place of all it applied.
    pub(super) const fn restored(&mut self) {
        self.imaging();
        self.imaged();
    }

    /// Another replica asked for chunks of its image.
    pub(super) const fn fetched(&mut self, now: Time) {
        self.waits = Some(now.after(FETCHES));
    }

    /// Whether another replica is fetching its image.
    pub(super) fn fetching(&self, now: Time) -> bool {
        self.waits.is_some_and(|until| now < until)
    }

    /// Whether the next image waits for a replica that is fetching the
    /// last, of `size` bytes, which would begin again.
    pub(super) fn puts_off(&self, now: Time, size: u64) -> bool {
        self.fetching(now) && self.compaction.put_off((self.since.logged, size))
    }

    /// Whether `applied` is far enough past `base`, whose image took `size`
    /// bytes, for the next.
    pub(super) const fn due(&self, base: Index, applied: Index, size: u64) -> bool {
        let Commands { logged, spent } = self.since;
        self.compaction.overlong(spent, (logged, size))
            || self.compaction.due(base, applied, (logged, size))
    }
}

/// How long a follower that applied enough for its next image waits for its
/// leader to say where it ends, in milliseconds: the leader had it as soon, and
/// says so at once, unless it is far ahead.
pub(super) const LEADS: u64 = 250;

/// Where a replica takes its next image, as its leader has it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Plan {
    at: Option<Index>,
    /// Since when it waits for the leader to say so.
    since: Option<Time>,
}

impl Plan {
    /// The leader had all take the next image once the log is applied up to
    /// `at`: nobody waits for it to say so any more.
    pub(super) const fn agreed(&mut self, at: Index) {
        self.at = Some(at);
        self.since = None;
    }

    /// Whether it is past `applied` in a log that ends at `last`.
    pub(super) fn lies_in(&self, applied: Index, last: Index) -> bool {
        self.at.is_some_and(|at| at > applied && at <= last)
    }

    /// Where the next image is taken, if the log up to `commit` reaches there:
    /// only once.
    pub(super) fn reached(&mut self, commit: Index) -> Option<Index> {
        self.at.take_if(|at| *at <= commit)
    }

    /// The replica has enough applied at `now` for its next image: whether it
    /// waited long enough to take it where it is.
    pub(super) fn ripe(&mut self, now: Time) -> bool {
        let since = *self.since.get_or_insert(now);
        now >= since.after(LEADS)
    }

    /// It takes an image.
    pub(super) const fn done(&mut self) {
        self.since = None;
    }
}

/// When a replica puts a snapshot in place of the entries it applied.
///
/// Taking an image costs about as much as the state is large, so a
/// replica that takes one after a fixed number of entries spends more of
/// its time on images the larger its state grows. One that waits until
/// its commands since the last image take about as many bytes as that
/// image ([`Compaction::with_state`]) spends a bounded share of its work
/// on them, however large its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    /// The fewest entries applied past the last snapshot.
    entries: u64,
    /// The bytes of commands that do for as many entries, however few they
    /// are, if any do.
    enough: Option<u64>,
    growth: Growth,
    /// The most bytes the commands applied past it take, however few they
    /// are, if they are bounded.
    limit: Option<u64>,
    /// The longest it may have taken to apply them, in milliseconds, if
    /// that is bounded.
    longest: Option<u64>,
}

/// What else a [`Compaction`] waits for, past its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Growth {
    /// Nothing.
    Entries,
    /// Commands since the last image that take as many bytes as it did,
    /// or `most` bytes, whichever is fewer.
    State { most: u64 },
}

impl Compaction {
    /// Once `entries` are applied past the last snapshot.
    #[must_use]
    pub const fn every(entries: u64) -> Self {
        Self {
            entries,
            enough: None,
            growth: Growth::Entries,
            limit: None,
            longest: None,
        }
    }

    /// Once at least `entries` are applied past the last snapshot, and
    /// their commands take as many bytes as the last image, or `most`
    /// bytes, whichever is fewer: a replica that keeps its log no longer
    /// than `most` bytes past its state.
    #[must_use]
    pub const fn with_state(entries: u64, most: u64) -> Self {
        Self {
            entries,
            enough: None,
            growth: Growth::State { most },
            limit: None,
            longest: None,
        }
    }

    /// The same, but commands of `bytes` do for the fewest entries: a few
    /// large ones are worth an image as many small ones are.
    #[must_use]
    pub const fn enough(mut self, bytes: u64) -> Self {
        self.enough = Some(bytes);
        self
    }

    /// The same, but also once the commands applied past the last snapshot
    /// take `bytes`, however few they are. The log since that snapshot is
    /// in memory and on the disk, so a count of entries alone bounds
    /// neither where the commands are large.
    #[must_use]
    pub const fn within(mut self, bytes: u64) -> Self {
        self.limit = Some(bytes);
        self
    }

    /// The same, but also once it took `longest` to apply the commands past
    /// the last snapshot: a replica that starts again applies them all before
    /// it serves, and some take many times as long as others of as many
    /// bytes. It still waits for an eighth of the bytes of the last image, so
    /// that it does not write a large state again for a few commands.
    #[must_use]
    pub fn applied_in(mut self, longest: Duration) -> Self {
        self.longest = Some(u64::try_from(longest.as_millis()).unwrap_or(u64::MAX));
        self
    }

    /// Never on its own, only when a follower needs one.
    #[must_use]
    pub const fn never() -> Self {
        Self::every(u64::MAX)
    }

    /// The most bytes the commands it keeps past an image take. A replica that
    /// is to catch up takes no more of them until the next.
    pub(super) const fn room(self) -> u64 {
        match self.limit {
            Some(limit) => limit,
            None => u64::MAX,
        }
    }

    /// Whether to put off the next image while a replica fetches the last,
    /// which took `imaged` bytes: the next would take its place, and the
    /// replica would have to begin again. It is put off until the commands
    /// applied since, which took `logged` bytes, take as many, by when a
    /// replica that is to catch up at all has fetched it, or come to the
    /// limit.
    pub(super) const fn put_off(self, (logged, imaged): (u64, u64)) -> bool {
        match self.limit {
            Some(limit) if logged >= limit => false,
            Some(_) | None => logged < imaged,
        }
    }

    /// Whether the commands applied since the last image, which took `imaged`
    /// bytes, took too long: `spent` milliseconds for `logged` bytes.
    const fn overlong(self, spent: u64, (logged, imaged): (u64, u64)) -> bool {
        match self.longest {
            Some(longest) => spent >= longest && logged.saturating_mul(PARTS) >= imaged,
            None => false,
        }
    }

    /// Whether `applied` is far enough past `base`, whose image took
    /// `imaged` bytes, where the commands applied since took `logged`.
    pub(super) const fn due(
        self,
        base: Index,
        applied: Index,
        (logged, imaged): (u64, u64),
    ) -> bool {
        if let Some(limit) = self.limit
            && logged >= limit
        {
            return true;
        }
        let few = applied.get().saturating_sub(base.get()) < self.entries;
        let little = match self.enough {
            Some(enough) => logged < enough,
            None => true,
        };
        if few && little {
            return false;
        }
        match self.growth {
            Growth::Entries => true,
            Growth::State { most } => logged >= imaged || logged >= most,
        }
    }
}
