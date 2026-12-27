//! Calls on the cluster that block, as those of a
//! [`PlotStore`](lenticel_core::PlotStore) do.

use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use oleaph_client::{Direct, Error, Page, Shards, Slice, Slicing};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, Deadline, KeyValue, Script, Span};
use tokio::runtime::Handle;

/// A namespace, reached through tasks of a runtime.
#[derive(Debug)]
pub(crate) struct Reached<S> {
    shards: Arc<S>,
    namespace: NamespaceId,
    runtime: Handle,
}

impl<S> Clone for Reached<S> {
    fn clone(&self) -> Self {
        Self {
            shards: Arc::clone(&self.shards),
            namespace: self.namespace,
            runtime: self.runtime.clone(),
        }
    }
}

impl<S: Shards + Send + 'static> Reached<S> {
    pub(crate) const fn new(shards: Arc<S>, namespace: NamespaceId, runtime: Handle) -> Self {
        Self {
            shards,
            namespace,
            runtime,
        }
    }

    pub(crate) fn run(&self, script: Script) -> Result<Vec<Answer>, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move { Direct::new(&*shards).run(namespace, script).await })
    }

    pub(crate) fn range(&self, span: Span) -> Result<Vec<KeyValue>, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move { Direct::new(&*shards).range(namespace, &span).await })
    }

    pub(crate) fn slice(&self, span: Span, slicing: Slicing) -> Result<Slice, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move {
            Direct::new(&*shards)
                .slice(namespace, &span, &slicing)
                .await
        })
    }

    pub(crate) fn get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move { Direct::new(&*shards).get(namespace, &key).await })
    }

    /// The entries from `start` on, a page of them, and where the next page
    /// starts.
    pub(crate) fn page(&self, start: Vec<u8>) -> Result<Page, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move { Direct::new(&*shards).page(namespace, &start).await })
    }

    /// The moment it is by the cluster's clock.
    pub(crate) fn now(&self) -> Deadline {
        self.shards.now()
    }

    /// Runs `call` as a task and waits for it, on whatever thread this is:
    /// a runtime does not let its own threads wait for a future.
    fn wait<T: Send + 'static>(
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
