//! Copies of what keys hold, kept near the program.

use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_client::Client;
use oleaph_live::{Copies, Value};
use oleaph_net::{Quic, Wall};
use oleaph_sdk::Raw;
use oleaph_shard::SpaceId;
use tokio::task::AbortHandle;

use crate::failure::{Code, Failure};

/// How many bytes of copies are kept, unless the program says.
pub(crate) const USUAL: usize = 16 << 20;

/// The copies of one client, and what hears of changes for them, until this is
/// dropped.
#[derive(Debug)]
pub(crate) struct Near {
    copies: Arc<Copies<Arc<Client<Quic, Wall>>>>,
    listening: AbortHandle,
}

impl Near {
    /// None yet of what is read through `client`, with room for `most` bytes.
    /// It is to be called on Tokio's threads.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub(crate) fn new(client: &Arc<Client<Quic, Wall>>, most: usize) -> Result<Self, Failure> {
        let copies = Copies::new(Arc::clone(client), most);
        let copies = Arc::new(copies.map_err(|error| Failure::new(Code::Io, &error))?);
        let heard = Arc::clone(&copies);
        let listening = tokio::spawn(async move { heard.listen().await }).abort_handle();
        Ok(Self { copies, listening })
    }

    /// The copies of what `keys` of `space` hold, if all are there.
    pub(crate) fn copies(&self, space: SpaceId, keys: &[Raw]) -> Option<Vec<Value>> {
        let copies = keys
            .iter()
            .map(|key| self.copies.copy(space, key.as_bytes()));
        copies.collect()
    }

    /// What `keys` of `space` hold, by their copies or as they are read.
    pub(crate) async fn get(&self, space: SpaceId, keys: &[Raw]) -> Result<Vec<Value>, Failure> {
        let read = keys
            .iter()
            .map(|key| self.copies.get(space, key.as_bytes()));
        let read: Result<_, _> = join_all(read).await.into_iter().collect();
        Ok(read?)
    }

    /// Drops the copies of `keys` of `space`, which the program wrote.
    pub(crate) fn forget(&self, space: SpaceId, keys: &[Raw]) {
        self.copies.forget(space, keys.iter().map(Raw::as_bytes));
    }
}

impl Drop for Near {
    fn drop(&mut self) {
        self.listening.abort();
    }
}
