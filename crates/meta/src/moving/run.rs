//! The operations on the region's operator and its moves, each run on
//! the meta shard's leader.

use oleaph_consensus::{Replicated, Transaction as _};

use oleaph_codec::Reader;

use super::{Advance, Advanced, Moves, Moving, NEXT_MOVE, Order, Ordered, next_move};
use crate::client::{recorded, retried};
use crate::error::{MetaError, Result};
use crate::operator::{Handover, OPERATOR, Operating};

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
    Ok(meta.read(Moves::read).await??)
}
