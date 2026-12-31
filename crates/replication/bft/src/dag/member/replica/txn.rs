//! A transaction at a replica.

use std::ops::Bound;

use oleaph_consensus::{Error, Replicated, Result, Transaction};
use oleaph_shard::Shard;
use oleaph_storage::{Command, Draft, Finished, KeyValue, Outcome, PagedError, Version};

use super::super::Holding;
use super::misrouted;
use crate::rejection::Fault;

/// A transaction on the state that the heights of a replica `R` made.
#[derive(Debug)]
pub struct Txn<'replica, R> {
    replica: &'replica R,
    holding: &'replica Holding,
    shard: Shard,
    draft: Draft,
}

impl<'replica, R> Txn<'replica, R> {
    /// One on the state `replica` has now.
    pub(super) fn begin(replica: &'replica R, holding: &'replica Holding) -> Self {
        let ledger = holding.ledger();
        let (shard, read_at) = (ledger.shard().clone(), ledger.kv().version());
        drop(ledger);
        Self {
            replica,
            holding,
            shard,
            draft: Draft::new(read_at),
        }
    }
}

impl<R: Replicated> Transaction for Txn<'_, R> {
    fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if !self.shard.keys().contains(key) {
            return Err(misrouted(self.shard.clone()));
        }
        let value = self
            .holding
            .read(|state| self.draft.get(state.kv(), key))
            .map_err(unread)?;
        Ok(value.map_err(oleaph_storage::Error::from)?)
    }

    fn range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Vec<KeyValue>> {
        let held = self.shard.keys();
        let read = self
            .holding
            .read(|state| self.draft.range_in(held, state.kv(), start, end));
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
                let confirmed = self.holding.read(|state| state.kv().confirm(&read));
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
