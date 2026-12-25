//! How many files the process may have open.

/// The share of the files the process may have open that clients leave it:
/// one in so many.
const KEPT: usize = 4;

/// How many of `files` clients may take.
pub(crate) const fn for_clients(files: usize) -> usize {
    files.saturating_sub(files.div_ceil(KEPT))
}

/// Lets the process have as many files open as the system grants it, and
/// tells how many that is: any number, where a connection is no file.
///
/// A process starts with a lower limit, often 1024, for the sake of old
/// programs that wait for files with `select`.
#[must_use]
pub fn widen() -> usize {
    #[cfg(unix)]
    let files = granted();
    #[cfg(not(unix))]
    let files: Option<u64> = None;
    files
        .and_then(|files| usize::try_from(files).ok())
        .unwrap_or(usize::MAX)
}

/// Raises the limit as far as the system lets it: how far, unless there is
/// none.
#[cfg(unix)]
fn granted() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    /// The most macOS grants a process whose own limit is higher.
    const GRANTED: u64 = 10_240;

    let maximum = getrlimit(Resource::Nofile).maximum;
    let least = maximum.map_or(GRANTED, |maximum| maximum.min(GRANTED));
    let _raised = [maximum, Some(least)].into_iter().find(|&current| {
        let limit = Rlimit { current, maximum };
        setrlimit(Resource::Nofile, limit).is_ok()
    });
    getrlimit(Resource::Nofile).current
}
