//! The chunks long bodies lie in, beside the replicas of the shards whose
//! catalogs name them: where a node keeps them, which are still named, and
//! how they follow the replicas and the keys that name them.

use std::io;

pub(crate) mod auditing;
pub(crate) mod depot;
pub(crate) mod following;
pub(crate) mod marking;
pub(crate) mod mending;

/// How many chunks are pulled, let go of, or asked about, at once.
const AT_ONCE: usize = 4;

/// Carries `work`, which reads or writes files, out off the runtime's
/// threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
