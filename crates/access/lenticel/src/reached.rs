//! Calls on the cluster that block, as those of a
//! [`PlotStore`](lenticel_core::PlotStore) do.

use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use oleaph_client::{Direct, Error, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, KeyValue, Script, Span};
use tokio::runtime::Handle;

/// A namespace, reached through tasks of a runtime.
pub(crate) struct Reached<S> {
    shards: Arc<S>,
    namespace: NamespaceId,
    runtime: Handle,
}

impl<S> fmt::Debug for Reached<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reached")
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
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

    pub(crate) fn get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
        let (shards, namespace) = (Arc::clone(&self.shards), self.namespace);
        self.wait(async move { Direct::new(&*shards).get(namespace, &key).await })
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
