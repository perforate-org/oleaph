//! Calls of apps that only read, for as long as what they read is still so.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use oleaph_shard::SpaceId;
use oleaph_storage::Call;

use crate::answer::Called;
use crate::asked::rates::Tab;

/// A future that borrows what it is of.
pub(crate) type Later<'of, T> = Pin<Box<dyn Future<Output = T> + Send + 'of>>;

/// Runs calls, and has what they read watched.
pub(crate) trait Watcher: Send + Sync {
    /// What `call` of an app of a space comes to, and what it read, if a change
    /// of any of that is told of. What it burns is put on `tab`.
    fn run<'of>(
        &'of self,
        call: (SpaceId, Call),
        tab: &'of Tab,
    ) -> Later<'of, (Called, Option<Arc<dyn Remains>>)>;
}

/// What a call read, which is watched for as long as this is there.
pub(crate) trait Remains: fmt::Debug + Send + Sync {
    /// Whether it still reads the same: whoever asks misses no change that was
    /// answered before.
    fn remains(&self) -> Later<'_, bool>;
}
