//! The operations on the region's operator and its moves, each run on
//! the meta shard's leader.

use oleaph_consensus::{Replicated, Transaction as _};

use oleaph_codec::Reader;

use super::flow::{self, Flushed, Note, Noted};
use super::{
    Advance, Advanced, Destination, Moves, Moving, NEXT_MOVE, Order, Ordered, Stage, next_move,
};
use crate::client::{recorded, retried};
use crate::moving::operator::{Handover, OPERATOR, Operating};
use crate::{MetaError, Result};

/// Records `handover` through `meta`, the meta shard's leader.
///
/// The operator it names alone moves the region's keys from then on: the
/// first claims the region with its own signature, and each one after is
/// handed it by the one before, with a greater serial.
///
/// # Errors
///
/// As [`create`](crate::create).
pub async fn operate(meta: &impl Replicated, handover: &Handover) -> Result<Operating> {
    retried(|| try_operate(meta, handover)).await
}

async fn try_operate(meta: &impl Replicated, handover: &Handover) -> Result<Operating> {
    let mut txn = meta.begin().await?;
    let recorded = operator(&mut txn)?;
    if let Err(unhanded) = handover.follows(recorded.as_ref()) {
        return Ok(Operating::Unhanded(unhanded));
    }
    txn.put(OPERATOR, handover.record());
    let _version = txn.commit().await?;
    Ok(Operating::Handed)
}

/// Records `order`, a move its operator signed, through `meta`, the meta
/// shard's leader.
///
/// # Errors
///
/// As [`create`](crate::create), and [`MetaError::Exhausted`] when its
/// serial is the last there is.
pub async fn order(meta: &impl Replicated, order: &Order) -> Result<Ordered> {
    retried(|| try_order(meta, order)).await
}

async fn try_order(meta: &impl Replicated, order: &Order) -> Result<Ordered> {
    let mut txn = meta.begin().await?;
    let operator = operator(&mut txn)?;
    let next = next_move(txn.get(NEXT_MOVE)?.as_deref())?;
    let moving = match order.admit(operator.as_ref(), next, |name| recorded(&mut txn, name))? {
        Ok(moving) => moving,
        Err(refused) => return Ok(refused),
    };
    let serial = moving.serial();
    let after = serial.checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(moving.key(), moving.record()?);
    txn.put(NEXT_MOVE, after.to_le_bytes());
    let _version = txn.commit().await?;
    Ok(Ordered::Recorded(serial))
}

/// Records how far the move `advance` names got, through `meta`, the meta
/// shard's leader: only once, while it is still just ordered.
///
/// # Errors
///
/// As [`create`](crate::create), and [`MetaError::Record`] when the
/// move's record does not decode.
pub async fn advance(meta: &impl Replicated, advance: Advance) -> Result<Advanced> {
    retried(|| try_advance(meta, advance)).await
}

async fn try_advance(meta: &impl Replicated, advance: Advance) -> Result<Advanced> {
    let mut txn = meta.begin().await?;
    let Some(record) = txn.get(&advance.key())? else {
        return Ok(Advanced::Unknown(advance.serial));
    };
    let mut reader = Reader::new(&record);
    let moving = Moving::decode(&mut reader)?;
    reader.finish()?;
    let advanced = match advance.apply(moving) {
        Ok(advanced) => advanced,
        Err(settled) => return Ok(settled),
    };
    txn.put(advanced.key(), advanced.record()?);
    let _version = txn.commit().await?;
    Ok(Advanced::Recorded)
}

/// Records the round of a flush `note` names, through `meta`, the meta
/// shard's leader: only the round after the one recorded, and only while
/// the flush goes on.
///
/// # Errors
///
/// As [`create`](crate::create), and [`MetaError::Record`] when the
/// move's record or the flush's progress does not decode.
pub async fn note(meta: &impl Replicated, note: &Note) -> Result<Noted> {
    retried(|| try_note(meta, note)).await
}

async fn try_note(meta: &impl Replicated, note: &Note) -> Result<Noted> {
    let mut txn = meta.begin().await?;
    let unknown = Ok(Noted::Unknown(note.serial()));
    let Some(record) = txn.get(&super::key_of(note.serial()))? else {
        return unknown;
    };
    let mut reader = Reader::new(&record);
    let moving = Moving::decode(&mut reader)?;
    reader.finish()?;
    let flush = matches!(moving.order.given.to, Destination::Flush(_));
    if !flush || moving.stage == Stage::Stopped {
        return unknown;
    }
    let key = flow::key_of(note.serial());
    let recorded = match txn.get(&key)? {
        Some(progress) => {
            let mut bytes = Reader::new(&progress);
            let recorded = Flushed::decode(&mut bytes)?;
            bytes.finish()?;
            recorded
        }
        None => Flushed::default(),
    };
    if !note.flushed().follows(&recorded) {
        return Ok(Noted::Behind(recorded.round()));
    }
    txn.put(key, note.flushed().record()?);
    let _version = txn.commit().await?;
    Ok(Noted::Recorded)
}

/// The handover `txn` reads under [`OPERATOR`], if any.
fn operator(txn: &mut impl oleaph_consensus::Transaction) -> Result<Option<Handover>> {
    let record = txn.get(OPERATOR)?;
    Ok(record
        .map(|record| Handover::from_record(&record))
        .transpose()?)
}

/// The region's operator and every move, as `meta`, the meta shard's
/// leader, holds them now: a linearizable read.
///
/// # Errors
///
/// As [`registry`](crate::registry).
pub async fn moves(meta: &impl Replicated) -> Result<Moves> {
    Ok(meta.read(|state| Moves::read(state.kv())).await??)
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_consensus::{
        Duty, FastPath, Members, NodeId, Reads, Replicated, Route, Transaction,
    };
    use oleaph_shard::{Shard, ShardState};
    use oleaph_storage::{
        Command, Deadline, End, KeyValue, KvState, Outcome, Span, Sure as _, Version, WriteBatch,
    };
    use parking_lot::Mutex;
    use std::collections::{BTreeMap, BTreeSet};
    use std::ops::Bound;

    use super::super::flow::Flushed;
    use super::super::{Destination, Flow, Medium, Move, Moving, Note, Noted, Order, Stage};
    use super::note;
    use crate::moving::operator::tests::signer;

    /// The meta shard's replica alone, which leads and applies each
    /// transaction's writes as it commits.
    struct Alone(Mutex<ShardState>);

    /// A transaction on [`Alone`]: it reads the newest state, and writes
    /// as it commits.
    struct Writes<'a> {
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

    /// The meta shard holding the moves `given`, each with its serial and
    /// stage.
    fn holding(given: &[(u64, Destination, Stage)]) -> Alone {
        let by = signer(1);
        let principal = oleaph_crypto::Principal::of(&by.verifying_key());
        let next = given
            .iter()
            .map(|(serial, _, _)| serial.saturating_add(1))
            .max()
            .unwrap_or(0);
        let mut batch = WriteBatch::new().put(super::NEXT_MOVE, next.to_le_bytes());
        for (serial, to, stage) in given {
            let span = Span::new("a", End::Unbounded).unwrap();
            let order = Order::sign(
                Move::new(*serial, "logs".parse().unwrap(), span, to.clone()),
                &by,
            );
            let moving = Moving::new(order, principal, *stage);
            batch = batch.put(moving.key(), moving.record().unwrap());
        }
        let mut state = ShardState::new(Shard::first(), KvState::default());
        let _applied = state.apply(Version::new(1), Command::Kv(batch)).sure();
        Alone(Mutex::new(state))
    }

    fn noted(meta: &Alone, serial: u64, flushed: &Flushed) -> Noted {
        note(meta, &Note::new(serial, flushed.clone()))
            .now_or_never()
            .unwrap()
            .unwrap()
    }

    /// A round is recorded once, after the one before, and only for a
    /// flush that goes on.
    #[test]
    fn a_flush_records_each_round_once_in_turn() {
        let flush = Destination::Flush(Flow::new("archive".parse().unwrap()));
        let meta = holding(&[
            (0, flush.clone(), Stage::Ordered),
            (1, flush, Stage::Stopped),
            (2, Destination::Medium(Medium::Pages), Stage::Ordered),
        ]);
        let first = Flushed::default().following(Vec::new());
        let second = first.following(Vec::new());
        assert_eq!(noted(&meta, 0, &second), Noted::Behind(0), "not ahead");
        assert_eq!(noted(&meta, 0, &first), Noted::Recorded, "the first");
        assert_eq!(noted(&meta, 0, &first), Noted::Behind(1), "once");
        assert_eq!(noted(&meta, 0, &second), Noted::Recorded, "the next");
        assert_eq!(noted(&meta, 1, &first), Noted::Unknown(1), "stopped");
        assert_eq!(noted(&meta, 2, &first), Noted::Unknown(2), "no flush");
        assert_eq!(noted(&meta, 3, &first), Noted::Unknown(3), "no move");
        let moves = meta
            .read(|state| super::super::Moves::read(state.kv()))
            .now_or_never()
            .unwrap()
            .unwrap()
            .unwrap();
        let flushes = moves.flushes();
        assert_eq!(
            flushes.first().map(super::super::Flushing::flushed),
            Some(&second),
            "as far as it got"
        );
    }
}
