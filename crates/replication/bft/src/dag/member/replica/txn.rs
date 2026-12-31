//! Transactions that a member carries out for its own node.

use std::ops::Bound;

use oleaph_consensus::{Error, Replicated as _, Result, Transaction};
use oleaph_shard::Shard;
use oleaph_storage::{Command, Draft, Finished, KeyValue, Outcome, PagedError, Version};

use super::{Host, Replica, misrouted};
use crate::rejection::Fault;

/// A transaction on the state a replica's heights made.
#[derive(Debug)]
pub struct Txn<'replica, H> {
    replica: &'replica Replica<H>,
    shard: Shard,
    draft: Draft,
}

impl<'replica, H> Txn<'replica, H> {
    /// One of `replica`, a member of `shard`, on its state at `read_at`.
    pub(super) fn new(replica: &'replica Replica<H>, (shard, read_at): (Shard, Version)) -> Self {
        Self {
            replica,
            shard,
            draft: Draft::new(read_at),
        }
    }
}

impl<H: Host> Transaction for Txn<'_, H> {
    fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if !self.shard.keys().contains(key) {
            return Err(misrouted(self.shard.clone()));
        }
        let holding = &self.replica.holding;
        let value = holding
            .read(|state| self.draft.get(state.kv(), key))
            .map_err(unread)?;
        Ok(value.map_err(oleaph_storage::Error::from)?)
    }

    fn range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Vec<KeyValue>> {
        let held = self.shard.keys();
        let holding = &self.replica.holding;
        let read = holding.read(|state| self.draft.range_in(held, state.kv(), start, end));
        Ok(read.map_err(unread)?.map_err(oleaph_storage::Error::from)?)
    }

    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.draft.put(key, value);
    }

    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.draft.delete(key);
    }

    async fn commit(self) -> Result<Version> {
        let transaction = match self.draft.finish() {
            Finished::Writes(transaction) => transaction,
            Finished::Reads(read) => {
                let holding = &self.replica.holding;
                let confirmed = holding.read(|state| state.kv().confirm(&read));
                return Ok(confirmed
                    .map_err(unread)?
                    .map_err(oleaph_storage::Error::from)?);
            }
        };
        let outcome = self.replica.propose(Command::Txn(transaction)).await?;
        if let Outcome::Committed(version) = outcome {
            return Ok(version);
        }
        if let Outcome::Aborted(abort) = outcome {
            return Err(oleaph_storage::Error::from(abort).into());
        }
        Err(Error::Failed(
            format!("a transaction settled as {outcome:?}").into(),
        ))
    }
}

/// The failure of a read of keys the replica could not read.
fn unread(error: PagedError) -> Error {
    Error::Failed(Fault::from(error).into())
}
