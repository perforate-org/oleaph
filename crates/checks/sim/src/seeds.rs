//! Running many seeds side by side.
//!
//! A simulated cluster runs on one thread, so a test that runs its seeds
//! one after another keeps one core busy. Each seed's run depends only on
//! the seed, whatever thread it runs on, so running several at once
//! changes nothing but how long the test takes.

use std::num::NonZeroUsize;
use std::thread;

use parking_lot::Mutex;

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
    use super::each_seed;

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
}
