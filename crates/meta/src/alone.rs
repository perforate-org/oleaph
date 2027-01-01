//! A replica of the meta shard for tests, which needs no other.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_consensus::{
    Duty, FastPath, Members, NodeId, Reads, Recorded, Replicated, Route, Transaction, Watched,
};
use oleaph_shard::{Applied, Shard, ShardState};
use oleaph_storage::{
    Command, Deadline, Draft, Finished, KeyValue, KvState, Outcome, Sure as _, Version, WriteBatch,
};
use parking_lot::Mutex;

/// The meta shard's replica alone, which leads and applies each
/// transaction's writes as it commits.
#[derive(Debug)]
pub(crate) struct Alone(Mutex<ShardState>);

impl Alone {
    /// The replica, holding `state`.
    pub(crate) const fn new(state: ShardState) -> Self {
        Self(Mutex::new(state))
    }

    /// The replica, holding nothing yet.
    pub(crate) fn empty() -> Self {
        Self::new(ShardState::new(Shard::first(), KvState::default()))
    }

    /// The replica, holding what `held` puts.
    pub(crate) fn holding(held: WriteBatch) -> Self {
        let mut state = ShardState::new(Shard::first(), KvState::default());
        let _applied = state.apply(Version::new(1), Command::Kv(held)).sure();
        Self::new(state)
    }

    /// What the replica holds.
    pub(crate) fn held(&self) -> KvState {
        self.0.lock().kv().clone()
    }
}

/// A transaction on [`Alone`]: it reads the state as it began, with its own
/// writes, and writes as it commits.
#[derive(Debug)]
pub(crate) struct Writes<'a> {
    alone: &'a Alone,
    draft: Draft,
}

impl Transaction for Writes<'_> {
    fn get(&mut self, key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        let state = self.alone.0.lock();
        self.draft
            .get(state.kv(), key)
            .sure()
            .map_err(|error| oleaph_storage::Error::from(error).into())
    }

    fn range(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        let state = self.alone.0.lock();
        self.draft
            .range(state.kv(), start, end)
            .sure()
            .map_err(|error| oleaph_storage::Error::from(error).into())
    }

    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.draft.put(key, value);
    }

    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.draft.delete(key);
    }

    async fn commit(self) -> oleaph_consensus::Result<Version> {
        let mut state = self.alone.0.lock();
        let next = Version::new(state.kv().version().get().saturating_add(1));
        if let Finished::Writes(transaction) = self.draft.finish() {
            let applied = state.apply(next, Command::Txn(transaction)).sure();
            if let Applied::Data(Outcome::Aborted(why)) = applied {
                return Err(oleaph_storage::Error::Aborted(why).into());
            }
        }
        drop(state);
        Ok(next)
    }
}

impl FastPath for Alone {}

impl Recorded for Alone {}

impl Watched for Alone {}

impl Replicated for Alone {
    type Medium = oleaph_storage::Memory;
    type Txn<'replica> = Writes<'replica>;

    fn node(&self) -> NodeId {
        NodeId::new(1)
    }

    fn shard(&self) -> Shard {
        Shard::first()
    }

    fn moment(&self) -> Deadline {
        Deadline::ZERO
    }

    const READS: Reads = Reads::Linearizable;

    fn route(&self) -> Route {
        Route::Here
    }

    fn duty(&self) -> Duty {
        Duty::Mine
    }

    fn members(&self) -> Members {
        Members::new(BTreeSet::new(), BTreeMap::new(), 0)
    }

    async fn begin(&self) -> oleaph_consensus::Result<Writes<'_>> {
        Ok(Writes {
            alone: self,
            draft: Draft::new(self.0.lock().kv().version()),
        })
    }

    async fn read<R: Send>(
        &self,
        read: impl FnOnce(oleaph_shard::Reading<'_, oleaph_storage::Memory>) -> R + Send,
    ) -> oleaph_consensus::Result<R> {
        Ok(read(oleaph_shard::Reading::from(&*self.0.lock())))
    }

    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        Ok(moment)
    }

    async fn propose(&self, _command: Command) -> oleaph_consensus::Result<Outcome> {
        Ok(Outcome::Committed(Version::ZERO))
    }
}
