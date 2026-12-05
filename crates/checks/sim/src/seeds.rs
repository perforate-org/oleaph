//! Which seeds to run, and running many of them side by side.
//!
//! A simulated cluster runs on one thread, so a test that runs its seeds
//! one after another keeps one core busy. Each seed's run depends only on
//! the seed, whatever thread it runs on, so running several at once
//! changes nothing but how long the test takes.
//!
//! The environment picks the seeds: `OLEAPH_SIM_SEED=<seed>` runs just
//! one, to reproduce a failure; `OLEAPH_SIM_SEEDS=<n>` runs the first
//! `n`; and `OLEAPH_SIM_SHARD=<k>/<n>` runs only those that leave `k`
//! divided by `n`, so `n` jobs share the seeds between them.

use std::num::{NonZeroU64, NonZeroUsize};
use std::thread;

use parking_lot::Mutex;

/// The seeds a test runs, as the environment says: the first `default`
/// unless it says otherwise, and `regressions`, seeds that once failed,
/// every time.
///
/// # Errors
///
/// When a variable is set but does not read as it should.
pub fn seeds(default: u64, regressions: &[u64]) -> Result<Vec<u64>, BadSeeds> {
    Ok(Chosen::from_env()?.seeds(default, regressions))
}

/// The seeds the environment chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chosen {
    /// Just this one.
    one: Option<u64>,
    /// The first this many.
    count: Option<u64>,
    /// Of them, those in this shard.
    shard: Shard,
}

impl Chosen {
    /// As `OLEAPH_SIM_SEED`, `OLEAPH_SIM_SEEDS` and `OLEAPH_SIM_SHARD`
    /// say.
    fn from_env() -> Result<Self, BadSeeds> {
        let shard = match std::env::var("OLEAPH_SIM_SHARD") {
            Ok(text) => Shard::parse(&text).ok_or(BadSeeds("OLEAPH_SIM_SHARD"))?,
            Err(_) => Shard::WHOLE,
        };
        Ok(Self {
            one: var("OLEAPH_SIM_SEED")?,
            count: var("OLEAPH_SIM_SEEDS")?,
            shard,
        })
    }

    /// The seeds: the one chosen, or of the first `count`, else
    /// `default`, and of `regressions` past them, those in the shard.
    fn seeds(self, default: u64, regressions: &[u64]) -> Vec<u64> {
        if let Some(seed) = self.one {
            return vec![seed];
        }
        let count = self.count.unwrap_or(default);
        let regressions = regressions.iter().copied().filter(|seed| *seed >= count);
        (0..count)
            .chain(regressions)
            .filter(|seed| self.shard.holds(*seed))
            .collect()
    }
}

/// A variable the environment sets that does not read as it should.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} does not read as it should")]
pub struct BadSeeds(&'static str);

/// The number `name` holds, if the environment sets it.
fn var(name: &'static str) -> Result<Option<u64>, BadSeeds> {
    std::env::var(name)
        .ok()
        .map(|text| text.parse().map_err(|_| BadSeeds(name)))
        .transpose()
}

/// One of the parts the seeds are shared into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shard {
    index: u64,
    of: NonZeroU64,
}

impl Shard {
    /// Every seed.
    const WHOLE: Self = Self {
        index: 0,
        of: NonZeroU64::MIN,
    };

    /// `<k>/<n>`, with `k` below `n`.
    fn parse(text: &str) -> Option<Self> {
        let (index, of) = text.split_once('/')?;
        let shard = Self {
            index: index.parse().ok()?,
            of: of.parse().ok()?,
        };
        (shard.index < shard.of.get()).then_some(shard)
    }

    /// Whether it runs `seed`.
    fn holds(self, seed: u64) -> bool {
        seed.checked_rem(self.of.get()) == Some(self.index)
    }
}

/// Runs `run` on every seed, as many at once as there are cores, and
/// returns the results in the order of `seeds`.
///
/// # Errors
///
/// When a run panics: the error holds its payload, which the panic hook
/// has already reported with the seed's message. The other runs finish
/// first.
pub fn each_seed<T, F>(seeds: &[u64], run: F) -> thread::Result<Vec<T>>
where
    T: Send,
    F: Fn(u64) -> T + Sync,
{
    let workers = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(seeds.len());
    let queue = Mutex::new(seeds.iter().copied().enumerate());
    // Each worker takes the next seed when it is done with one, so a long
    // run does not hold up the seeds behind it. The lock is held only
    // while taking a seed.
    let work = || -> Vec<(usize, T)> {
        std::iter::from_fn(|| queue.lock().next())
            .map(|(index, seed)| (index, run(seed)))
            .collect()
    };
    let parts = thread::scope(|scope| {
        #[expect(
            clippy::needless_collect,
            reason = "every worker must start before the first is joined"
        )]
        let handles: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        handles
            .into_iter()
            .map(thread::ScopedJoinHandle::join)
            .collect::<thread::Result<Vec<_>>>()
    })?;
    let mut results: Vec<(usize, T)> = parts.into_iter().flatten().collect();
    results.sort_unstable_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

#[cfg(test)]
mod tests {
    use super::{Chosen, Shard, each_seed};

    #[test]
    fn results_keep_the_order_of_the_seeds() {
        let seeds: Vec<u64> = (0..64).rev().collect();
        let doubled = each_seed(&seeds, |seed| seed * 2).ok();
        let expected: Vec<u64> = seeds.iter().map(|seed| seed * 2).collect();
        assert_eq!(doubled, Some(expected));
    }

    #[test]
    fn no_seeds_give_no_results() {
        assert_eq!(each_seed(&[], |seed| seed).ok(), Some(Vec::new()));
    }

    #[test]
    fn a_panicking_run_is_an_error() {
        let result = each_seed(&[1, 2, 3], |seed| {
            assert_ne!(seed, 2, "seed 2 fails");
            seed
        });
        assert!(result.is_err());
    }

    #[test]
    fn the_seeds_chosen_are_shared_between_shards() {
        let all = Chosen {
            one: None,
            count: None,
            shard: Shard::WHOLE,
        };
        assert_eq!(
            all.seeds(3, &[1, 7]),
            [0, 1, 2, 7],
            "the default and regressions"
        );
        let first = Chosen {
            count: Some(5),
            ..all
        };
        assert_eq!(first.seeds(3, &[]), [0, 1, 2, 3, 4], "a count");
        let one = Chosen {
            one: Some(9),
            ..first
        };
        assert_eq!(one.seeds(3, &[]), [9], "just one");
        let shard = Shard::parse("1/3").unwrap();
        let second = Chosen { shard, ..first };
        assert_eq!(second.seeds(3, &[7, 8]), [1, 4, 7], "a third of them");
        assert_eq!(Shard::parse("3/3"), None, "past the last");
        assert_eq!(Shard::parse("0/0"), None, "of none");
        assert_eq!(Shard::parse("1"), None, "of what");
        assert_eq!(Shard::parse("a/3"), None, "not a number");
    }
}
