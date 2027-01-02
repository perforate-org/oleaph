//! How a replica runs: its timing, and the async runtime and wall clock
//! [`declare_config!`](crate::declare_config) binds it to.

use std::fmt::Debug;
use std::num::NonZeroU64;
use std::ops::Range;
use std::time::{Duration, SystemTime};

use oleaph_cft::{Compaction, Waiting};
use oleaph_levels::Release;
use oleaph_storage::Deadline;
use openraft_rt::AsyncRuntime;

/// The wall clock a leader stamps its proposals with: the moment the
/// deadlines of values are judged by as the proposal applies.
pub trait Clock {
    /// The moment now.
    fn now() -> Deadline;
}

/// The moment now on this machine's wall clock: the [`Clock`] a
/// [`declare_config!`](crate::declare_config) without one uses.
#[must_use]
pub fn wall() -> Deadline {
    Deadline::of(SystemTime::now())
}

/// What a replica runs on: an async runtime, and a wall clock.
///
/// So the same replica runs on Tokio and the machine's clock in
/// production, and on a deterministic simulator and its clock in tests.
///
/// Declare one with [`declare_config!`](crate::declare_config).
pub trait Config: Clock + Debug + Send + Sync + 'static {
    /// The runtime its tasks and timers run on.
    type Runtime: AsyncRuntime;

    /// What drives each replica's core: threads of its own, or the
    /// runtime's tasks.
    const DRIVE: Drive;
}

/// What drives a replica's core: tells it the time and syncs its journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Drive {
    /// Threads of its own on the machine's clock: one ticks, one syncs
    /// the journal outside the core's lock, batching what queued
    /// meanwhile. For production.
    Threads,
    /// A task on the runtime, on the runtime's clock, and whoever hands
    /// it work: it syncs before it returns, under the core's lock. For a
    /// deterministic simulation, whose runtime owns the time.
    Runtime,
}

/// How a replica times itself and waits.
///
/// How often a leader sends heartbeats, how long a follower waits for one
/// before it stands for election, how often a replica compacts its log
/// into a snapshot, and how a task that awaits its answer waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    heartbeat: Duration,
    election: (Duration, Duration),
    compaction: Compaction,
    waiting: Waiting,
    trailing: Option<NonZeroU64>,
    release: Release,
}

/// The most bytes of commands a replica applies past its last snapshot,
/// however few they are: 5000 commands of a megabyte would take 5 GB of
/// memory and of disk. An image is far smaller, so taking one this often
/// costs little (3 nodes on one machine, values of 1 MiB: a fifth more
/// bytes written, a fifth of the memory).
const LONGEST_LOG: u64 = 512 << 20;

/// The bytes of commands that are worth a snapshot as 5000 entries are: a
/// load of a million edges comes in under 2000, and would keep 200 MiB of
/// them in memory and on the disk beside a state of a quarter of that.
const LARGE_LOG: u64 = 32 << 20;

/// The bytes of commands past its last snapshot that are worth another to a
/// replica however large its state: they are in memory and on the disk beside it.
const LONG_LOG: u64 = 128 << 20;

/// The longest a replica takes to apply what came since its last snapshot, about,
/// when it starts again: every shard of a cluster that went down whole is away
/// for that long. Changes of a graph take some 0.15 µs for each byte of their
/// commands, so 128 MiB of them took 20 s.
const LONGEST_REPLAY: Duration = Duration::from_secs(3);

/// How long a shard that is written to no more keeps the log of what its state
/// holds already.
const REST: Duration = Duration::from_secs(10);

/// Heartbeats every 50 ms, elections after 150 to 300 ms without one, and
/// a snapshot once 5000 entries, or some of 32 MiB, are applied past the last
/// one and their commands take as many bytes as its image, or 128 MiB, or once
/// they take 512 MiB or took 3 s to apply, however few they are, or a mebibyte
/// and none came for 10 s; a task that awaits an answer sleeps until it comes ([`Waiting::Asleep`]).
impl Default for Settings {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_millis(50),
            election: (Duration::from_millis(150), Duration::from_millis(300)),
            compaction: Compaction::with_state(5000, LONG_LOG)
                .enough(LARGE_LOG)
                .within(LONGEST_LOG)
                .applied_in(LONGEST_REPLAY)
                .at_rest(REST),
            waiting: Waiting::Asleep,
            trailing: None,
            release: Release::OURS,
        }
    }
}

impl Settings {
    /// Heartbeats every `heartbeat`, and an election after a wait drawn
    /// from `election` without one.
    ///
    /// # Errors
    ///
    /// [`BadSettings`] unless the heartbeat is shorter than the shortest
    /// wait, and the shortest wait shorter than the longest: a follower
    /// would stand while its leader is alive, or every follower at once.
    pub fn timed(heartbeat: Duration, election: Range<Duration>) -> Result<Self, BadSettings> {
        if heartbeat.is_zero() || heartbeat >= election.start || election.start >= election.end {
            return Err(BadSettings);
        }
        Ok(Self {
            heartbeat,
            election: (election.start, election.end),
            ..Self::default()
        })
    }

    /// The same, compacting the log as `compaction` says.
    #[must_use]
    pub const fn compacting(mut self, compaction: Compaction) -> Self {
        self.compaction = compaction;
        self
    }

    /// The same, doing commands as `release` does: for trials of a cluster
    /// whose nodes are of several.
    #[must_use]
    pub const fn releasing(mut self, release: Release) -> Self {
        self.release = release;
        self
    }

    /// Which release does the commands.
    #[must_use]
    pub const fn release(&self) -> Release {
        self.release
    }

    /// How often a leader sends heartbeats.
    #[must_use]
    pub const fn heartbeat(&self) -> Duration {
        self.heartbeat
    }

    /// How long a follower waits for its leader, at least and at most.
    #[must_use]
    pub const fn election(&self) -> Range<Duration> {
        self.election.0..self.election.1
    }

    /// How often a replica compacts its log.
    #[must_use]
    pub const fn compaction(&self) -> Compaction {
        self.compaction
    }

    /// The same, a task that awaits an answer waiting as `waiting` says.
    #[must_use]
    pub const fn awaiting(mut self, waiting: Waiting) -> Self {
        self.waiting = waiting;
        self
    }

    /// The same, each replica keeping what it applied lately, up to `bytes`
    /// bytes, for an [`Archive`](crate::Archive) to take.
    #[must_use]
    pub const fn trailing(mut self, bytes: NonZeroU64) -> Self {
        self.trailing = Some(bytes);
        self
    }

    /// How many bytes of what it applied a replica keeps, if it does.
    #[must_use]
    pub const fn trail(&self) -> Option<NonZeroU64> {
        self.trailing
    }

    /// How a task that awaits an answer waits.
    #[must_use]
    pub const fn waiting(&self) -> Waiting {
        self.waiting
    }
}

/// Settings whose heartbeat is not shorter than the shortest wait for an
/// election, or whose waits are no range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a heartbeat must be shorter than the shortest wait for an election, and that than the longest"
)]
pub struct BadSettings;

/// Declares a [`Config`] that runs on `$runtime`, and stamps proposals
/// with the moment `$clock` gives, or the machine's wall clock
/// ([`wall`](crate::wall)) when none is named.
///
/// Its replicas are driven by the runtime ([`Drive::Runtime`]), or, given `threads` in place of a
/// clock, by threads of their own on the wall clock ([`Drive::Threads`]).
///
/// ```
/// oleaph_raft::declare_config!(
///     /// Replicas on the deterministic simulator.
///     pub Simulated, openraft_rt_sim::SimRuntime
/// );
/// fn assert_config<C: oleaph_raft::Config>() {}
/// assert_config::<Simulated>();
/// ```
#[macro_export]
macro_rules! declare_config {
    ($(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty) => {
        $crate::declare_config!($(#[$meta])* $vis $name, $runtime, $crate::wall);
    };
    ($(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty, threads) => {
        $crate::declare_config!(@ $(#[$meta])* $vis $name, $runtime, $crate::wall, Threads);
    };
    ($(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty, $clock:path) => {
        $crate::declare_config!(@ $(#[$meta])* $vis $name, $runtime, $clock, Runtime);
    };
    (@ $(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty, $clock:path, $drive:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        #[non_exhaustive]
        $vis struct $name;

        impl $crate::Config for $name {
            type Runtime = $runtime;
            const DRIVE: $crate::Drive = $crate::Drive::$drive;
        }

        impl $crate::Clock for $name {
            fn now() -> $crate::Deadline {
                $clock()
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_cft::{Compaction, Waiting};

    use super::{BadSettings, Settings};

    #[test]
    fn settings_time_heartbeats_below_elections() {
        let ms = Duration::from_millis;
        let settings = Settings::timed(ms(20), ms(100)..ms(200)).unwrap();
        assert_eq!(settings.heartbeat(), ms(20));
        assert_eq!(settings.election(), ms(100)..ms(200));
        assert_eq!(settings.compaction(), Settings::default().compaction());
        for (heartbeat, election) in [
            (ms(0), ms(100)..ms(200)),
            (ms(100), ms(100)..ms(200)),
            (ms(20), ms(200)..ms(200)),
            (ms(20), ms(200)..ms(100)),
        ] {
            assert_eq!(
                Settings::timed(heartbeat, election.clone()),
                Err(BadSettings),
                "{heartbeat:?} {election:?}"
            );
        }
        let never = settings.compacting(Compaction::never());
        assert_eq!(never.compaction(), Compaction::never());
        let default = Settings::default();
        assert!(
            default.heartbeat() < default.election().start,
            "{default:?}"
        );
    }

    #[test]
    fn a_log_grows_to_512_mib_or_3_s_at_most() {
        let entries = Compaction::with_state(5000, 134_217_728);
        let bounded = entries.enough(33_554_432).within(536_870_912);
        assert_eq!(
            Settings::default().compaction(),
            bounded
                .applied_in(Duration::from_secs(3))
                .at_rest(Duration::from_secs(10))
        );
    }

    #[test]
    fn settings_say_how_tasks_await_answers() {
        assert_eq!(Settings::default().waiting(), Waiting::Asleep);
        let awake = Waiting::Awake(Duration::from_micros(100));
        assert_eq!(Settings::default().awaiting(awake).waiting(), awake);
    }
}
