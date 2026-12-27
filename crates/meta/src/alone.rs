//! A replica of the meta shard for tests, which needs no other.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_consensus::{Duty, FastPath, Members, NodeId, Reads, Replicated, Route, Transaction};
use oleaph_shard::{Shard, ShardState};
use oleaph_storage::{
    Command, Deadline, KeyValue, KvState, Outcome, Sure as _, Version, WriteBatch,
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
}

/// A transaction on [`Alone`]: it reads the newest state, and writes
/// as it commits.
#[derive(Debug)]
pub(crate) struct Writes<'a> {
    alone: &'a Alone,
    batch: WriteBatch,
}

impl Transaction for Writes<'_> {
    fn get(&mut self, key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        let state = self.alone.0.lock();
        Ok(state.kv().get(key).sure().map(std::borrow::Cow::into_owned))
    }

    fn range(
        &mut self,
        _start: Bound<&[u8]>,
        _end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        Ok(Vec::new())
    }

    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.batch = std::mem::take(&mut self.batch).put(key, value);
    }

    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.batch = std::mem::take(&mut self.batch).delete(key);
    }

    async fn commit(self) -> oleaph_consensus::Result<Version> {
        let mut state = self.alone.0.lock();
        let next = Version::new(state.kv().version().get().saturating_add(1));
        let _outcome = state.apply(next, Command::Kv(self.batch)).sure();
        drop(state);
        Ok(next)
    }
}

impl FastPath for Alone {}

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
            batch: WriteBatch::new(),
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
