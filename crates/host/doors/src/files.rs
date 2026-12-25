//! How many files the process may have open.

/// The share of the files the process may have open that clients leave it:
/// one in so many.
const KEPT: usize = 4;

/// How many of `files` clients may take.
pub(crate) const fn for_clients(files: usize) -> usize {
    files.saturating_sub(files.div_ceil(KEPT))
}

/// Lets the process have as many files open as the system grants it, and
/// tells how many that is.
///
/// A process starts with a lower limit, often 1024, for the sake of old
/// programs that wait for files with `select`.
#[cfg(unix)]
#[must_use]
pub fn widen() -> usize {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    /// The most macOS grants a process whose own limit is higher.
    const GRANTED: u64 = 10_240;

    let maximum = getrlimit(Resource::Nofile).maximum;
    let least = maximum.map_or(GRANTED, |maximum| maximum.min(GRANTED));
    let _granted = [maximum, Some(least)].into_iter().find(|&current| {
        let limit = Rlimit { current, maximum };
        setrlimit(Resource::Nofile, limit).is_ok()
    });
    let files = getrlimit(Resource::Nofile).current;
    files.map_or(usize::MAX, |files| {
        usize::try_from(files).unwrap_or(usize::MAX)
    })
}

/// How many files the process may have open: where a connection is no file,
/// as many as it likes.
#[cfg(not(unix))]
#[must_use]
pub const fn widen() -> usize {
    usize::MAX
}
