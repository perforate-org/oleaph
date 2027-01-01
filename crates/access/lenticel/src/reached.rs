//! Calls on the cluster that block, as those of a
//! [`PlotStore`](lenticel_core::PlotStore) do.

use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use oleaph_client::{Direct, Error, Page, Shards, Slice, Slicing};
use oleaph_shard::SpaceId;
use oleaph_storage::{Answer, Deadline, KeyValue, Limit, Order, Script, Span, Window};
use tokio::runtime::Handle;

/// A space, reached through tasks of a runtime.
#[derive(Debug)]
pub(crate) struct Reached<S> {
    shards: Arc<S>,
    space: SpaceId,
    runtime: Handle,
}

impl<S> Clone for Reached<S> {
    fn clone(&self) -> Self {
        Self {
            shards: Arc::clone(&self.shards),
            space: self.space,
            runtime: self.runtime.clone(),
        }
    }
}

impl<S: Shards + Send + 'static> Reached<S> {
    pub(crate) const fn new(shards: Arc<S>, space: SpaceId, runtime: Handle) -> Self {
        Self {
            shards,
            space,
            runtime,
        }
    }

    /// The shards, the space, and the runtime whose tasks reach them.
    pub(crate) fn into_parts(self) -> (Arc<S>, SpaceId, Handle) {
        (self.shards, self.space, self.runtime)
    }

    pub(crate) fn run(&self, script: Script) -> Result<Vec<Answer>, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        self.wait(async move { Direct::new(&*shards).run(space, script).await })
    }

    pub(crate) fn range(&self, span: Span) -> Result<Vec<KeyValue>, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        self.wait(async move { Direct::new(&*shards).range(space, &span).await })
    }

    /// The first entry of `span`, if it holds any.
    pub(crate) fn first(&self, span: Span) -> Result<Option<KeyValue>, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        let window = Window::new(span, Order::Ascending, Limit::entries(1));
        self.wait(async move {
            let found = Direct::new(&*shards).window(space, &window).await;
            found.map(|found| found.into_iter().next())
        })
    }

    pub(crate) fn slice(&self, span: Span, slicing: Slicing) -> Result<Slice, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        self.wait(async move { Direct::new(&*shards).slice(space, &span, &slicing).await })
    }

    pub(crate) fn get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        self.wait(async move { Direct::new(&*shards).get(space, &key).await })
    }

    /// The entries from `start` on, a page of them, and where the next page
    /// starts.
    pub(crate) fn page(&self, start: Vec<u8>) -> Result<Page, Error> {
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        self.wait(async move { Direct::new(&*shards).page(space, &start).await })
    }

    /// Returns once no power loss takes back what the shard of `key` told of
    /// before.
    pub(crate) async fn firm(&self, key: &[u8]) -> Result<(), Error> {
        Direct::new(&*self.shards).firm(self.space, key).await
    }

    /// The moment it is by the cluster's clock.
    pub(crate) fn now(&self) -> Deadline {
        self.shards.now()
    }

    /// Runs `call` as a task and waits for it, on whatever thread this is:
    /// a runtime does not let its own threads wait for a future.
    pub(crate) fn wait<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Error>> + Send + 'static,
    ) -> Result<T, Error> {
        let (answer, answered) = sync_channel(1);
        let _task = self.runtime.spawn(async move {
            // Nobody waits if this thread panicked.
            let _gone = answer.send(call.await);
        });
        answered
            .recv()
            .map_err(|_| Error::Failed("the runtime of the client ended".to_owned()))?
    }
}
