//! What a client stands on where it runs: how it reaches nodes, tells the time,
//! and does something apart from who asked for it.

pub(crate) mod stop;

use std::future::Future;

use futures_util::FutureExt as _;
use futures_util::future::{AbortHandle, Abortable};
use oleaph_client::Time as _;
use tokio::sync::oneshot;

use crate::failure::Failure;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use oleaph_net::{Endpoint, Wall, Way};

#[cfg(target_arch = "wasm32")]
pub(crate) use oleaph_js::Wall;

/// Everything goes by letters, as there are no sockets.
#[cfg(target_arch = "wasm32")]
pub(crate) type Way = oleaph_letters::Mail<Wall>;

/// There is none, as there are no sockets.
#[cfg(target_arch = "wasm32")]
pub(crate) type Endpoint = std::convert::Infallible;

/// Whether what one call began goes on for others. At the edge it ends with the
/// request that the call was for, so nobody else is to wait for it.
pub(crate) const GOES_ON: bool = cfg!(not(target_arch = "wasm32"));

/// Runs `task` whoever still waits for what it does. Outside Tokio's threads,
/// where there are such, it does not run.
pub(crate) fn apart(task: impl Future<Output = ()> + Send + 'static) {
    drop(Wall::apart(Box::pin(task)));
}

/// Runs `task` apart until the handle aborts it.
pub(crate) fn go_on(task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
    let (handle, stopped) = AbortHandle::new_pair();
    let task = Abortable::new(task, stopped);
    apart(task.map(|_| ()));
    handle
}

/// What `task` came to, which goes on to its end though nobody waits for it.
pub(crate) async fn to_end<T: Send + 'static>(
    task: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    let (said, hears) = oneshot::channel();
    apart(async move {
        // Nobody may wait any more.
        drop(said.send(task.await));
    });
    hears
        .await
        .unwrap_or_else(|_| Err(Failure::internal(&"the call ended before it was done")))
}
