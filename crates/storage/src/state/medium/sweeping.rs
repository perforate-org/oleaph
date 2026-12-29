//! Sweeping keys kept on disk.

use std::ops::Bound;

use super::{Depth, Keys, Swept};
use crate::state::{Version, Versions};

/// How many keys a sweep reads before it writes what it changed: what it
/// holds in memory at once.
const BATCH: usize = 1024;

/// Keys and what they hold after a sweep: none for those that go.
type Changes = Vec<(Vec<u8>, Option<Versions>)>;

/// Passes every key of `keys` to `sweep`, a batch at a time, and what it
/// leaves of those it changed to `keep`: none for one that goes.
///
/// # Errors
///
/// When a key cannot be read or kept.
pub(super) fn sweep_in_batches<K: Keys>(
    keys: &mut K,
    newest: Version,
    sweep: &mut impl FnMut(&[u8], &mut Versions) -> Swept,
    keep: impl Fn(&mut K, &[u8], Option<Versions>) -> Result<(), K::Error>,
) -> Result<(), K::Error> {
    // The last batch finds no key left: the count bounds the walk even if
    // it were wrong.
    let batches = keys
        .count()
        .div_ceil(u64::try_from(BATCH).unwrap_or(u64::MAX))
        .saturating_add(1);
    let mut after = None;
    for _ in 0..batches {
        let start = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let (last, changes) = sweep_batch(keys, start, newest, sweep)?;
        for (key, versions) in changes {
            keep(keys, &key, versions)?;
        }
        if last.is_none() {
            break;
        }
        after = last;
    }
    Ok(())
}

/// Passes the keys from `start` on to `sweep`, at most [`BATCH`] of them:
/// the last one, or `None` once none is left, and what changed.
fn sweep_batch<K: Keys>(
    keys: &K,
    start: Bound<&[u8]>,
    newest: Version,
    sweep: &mut impl FnMut(&[u8], &mut Versions) -> Swept,
) -> Result<(Option<Vec<u8>>, Changes), K::Error> {
    let mut changes = Vec::new();
    let mut last = None;
    for record in keys
        .range(start, Bound::Unbounded, Depth::whole(newest))
        .take(BATCH)
    {
        let (key, versions) = record?;
        let mut versions = versions.into_owned();
        match sweep(&key, &mut versions) {
            Swept::Same => {}
            Swept::Changed => changes.push((key.to_vec(), Some(versions))),
            Swept::Gone => changes.push((key.to_vec(), None)),
        }
        last = Some(key.into_owned());
    }
    Ok((last, changes))
}
