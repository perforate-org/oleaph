//! Work that takes long.

/// What `work` makes, off the threads that wait for the network; `None` if it
/// failed, too.
pub(crate) async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok().flatten()
}
