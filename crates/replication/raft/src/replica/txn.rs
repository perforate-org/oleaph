//! Transactions on a replica's state, whichever core replicates it.

use std::future::Future;
use std::ops::Bound;

use oleaph_consensus::Transaction;
use oleaph_shard::{Applied, Shard, ShardStateOn};
use oleaph_storage::{AnyMedium, Command, Draft, Finished, KeyValue, Outcome, Version};

use crate::error::{Error, Result};

/// A replica a [`Txn`] reads from and commits through: a
/// [`Replica`](crate::Replica).
pub trait Holder: Sync {
    /// Runs `read` against the shard's state as the replica applied it.
    fn state<T>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> T) -> T;

    /// Replicates `command`, stamped with the leader's clock, and returns
    /// what applying it did, once the replica applied it.
    fn commit(&self, command: Command) -> impl Future<Output = Result<Applied>> + Send;
}

/// A transaction on a replicated state: it reads one version from its
/// replica `R`, holds its writes back, and commits them as one log entry
/// that every replica checks for conflicts as it applies it.
///
/// Dropping it without committing writes nothing.
#[derive(Debug)]
#[must_use = "a transaction writes nothing until it commits"]
pub struct Txn<'replica, R> {
    replica: &'replica R,
    /// The shard as the transaction began: it reads only keys in its span.
    shard: Shard,
    draft: Draft,
}

impl<'replica, R: Holder> Txn<'replica, R> {
    /// A transaction on `replica`'s `shard` that reads at `read_at`.
    pub(crate) const fn new(replica: &'replica R, shard: Shard, read_at: Version) -> Self {
        Self {
            replica,
            shard,
            draft: Draft::new(read_at),
        }
    }
}

impl<R> Txn<'_, R> {
    /// The version its reads see.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.draft.read_at()
    }
}

/// The version a command's writes made, or why it made none.
pub(crate) fn version(applied: Applied) -> Result<Version> {
    match applied {
        Applied::Data(Outcome::Committed(version) | Outcome::Prepared(version)) => Ok(version),
        Applied::Data(Outcome::Aborted(abort)) => Err(oleaph_storage::Error::from(abort).into()),
        Applied::Misrouted(shard) => Err(misrouted(shard)),
        Applied::Split(_) | Applied::Data(_) | _ => {
            Err(Error::Raft("a command applied as a split".into()))
        }
    }
}

pub(crate) fn misrouted(shard: Shard) -> Error {
    Error::Misrouted {
        shard: Box::new(shard),
    }
}

impl<R: Holder> Transaction for Txn<'_, R> {
    /// The value of `key`, with the transaction's own writes applied.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when `key` is not in the shard, and
    /// [`Error::Storage`] when so many writes committed since the
    /// transaction began that its version is forgotten.
    fn get(&mut self, key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        if !self.shard.span().contains(key) {
            return Err(misrouted(self.shard.clone()).into());
        }
        let value = self
            .replica
            .state(|state| self.draft.get(state.kv(), key))
            .map_err(Error::Medium)?;
        Ok(value.map_err(oleaph_storage::Error::from)?)
    }

    /// The entries between `start` and `end` that the shard holds, in key
    /// order, with the transaction's own writes applied.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] when the version is forgotten, as for
    /// [`Transaction::get`].
    fn range(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        let (start, end) = self.shard.span().clip(start, end);
        let entries = self
            .replica
            .state(|state| self.draft.range(state.kv(), start, end))
            .map_err(Error::Medium)?;
        Ok(entries.map_err(oleaph_storage::Error::from)?)
    }

    /// Sets `key` to `value` when the transaction commits.
    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.draft.put(key, value);
    }

    /// Removes `key` when the transaction commits.
    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.draft.delete(key);
    }

    /// Replicates the transaction and returns the version its writes made,
    /// once a quorum holds it and this replica applied it. A transaction
    /// that wrote nothing logs nothing: it is confirmed on this replica's
    /// state ([`oleaph_storage::KvStateOn::confirm`]) and returns its read
    /// version.
    ///
    /// # Errors
    ///
    /// [`Error::Storage`] with [`oleaph_storage::Error::Aborted`] when a
    /// write after the read version touched what it read: it wrote
    /// nothing, and running it again may succeed. Otherwise as
    /// [`crate::Replica::write`]; [`Error::Misrouted`] means the shard split
    /// before the transaction applied, and a key it touched moved.
    async fn commit(self) -> oleaph_consensus::Result<Version> {
        let transaction = match self.draft.finish() {
            Finished::Writes(transaction) => transaction,
            Finished::Reads(read) => {
                let confirmed = self
                    .replica
                    .state(|state| state.kv().confirm(&read))
                    .map_err(Error::Medium)?;
                return Ok(confirmed.map_err(oleaph_storage::Error::from)?);
            }
        };
        let applied = self.replica.commit(Command::Txn(transaction)).await?;
        Ok(version(applied)?)
    }
}
