//! Plain reads of a crash fault tolerant shard's newest values, beside the
//! transactions across shards that change what they read.
//!
//! A transaction commits at its primary first, and the other shards are told
//! after: until then each holds the old value with a part prepared beside
//! it. The leader answers a read of such a value with the locks of those
//! parts ([`Reply::Beside`]), and the reader asks their primaries. What it
//! read counts if none of them had committed by then, as none had when it
//! was read; otherwise the reader tells the shard and reads again
//! (`specs/glance`).

use futures_util::future::join_all;
use oleaph_shard::ShardId;
use oleaph_storage::{Decided, Fate, Lock};

use super::resolve::settle;
use crate::remote::{Call, Reply};
use crate::shards::pauses::pauses;
use crate::shards::{Error, Shards};

/// The reply of `shard`'s leader to `call`, once no transaction that
/// committed before is missing from what it read, if it is a read of the
/// newest values.
///
/// # Errors
///
/// [`Error::Unanswered`] when no leader answered, and [`Error::Contended`]
/// when each read met another transaction that had committed.
pub(crate) async fn glance(
    shards: &impl Shards,
    shard: ShardId,
    call: Call,
) -> Result<Reply, Error> {
    let mut pauses = pauses();
    let once_more = again(&call);
    let mut answered = shards.call(shard, call).await;
    loop {
        let reply = answered.ok_or(Error::Unanswered)?;
        let Reply::Beside(found, locks) = reply else {
            return Ok(reply);
        };
        if stands(shards, shard, &locks).await {
            return Ok(*found);
        }
        let (Some(read), Some(pause)) = (&once_more, pauses.next()) else {
            return Err(Error::Contended);
        };
        shards.pause(pause).await;
        answered = shards.call(shard, read.clone()).await;
    }
}

/// `call`, to be made again, if it reads the newest values a leader holds,
/// so that its reply may be a [`Reply::Beside`].
fn again(call: &Call) -> Option<Call> {
    let reads = matches!(
        call,
        Call::Latest(..)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestGraph(_)
            | Call::Await { .. }
    );
    reads.then(|| call.clone())
}

/// Whether what was read on `shard` beside `locks` stands, as none of their
/// transactions had committed: the shard is told of each that was decided.
async fn stands(shards: &impl Shards, shard: ShardId, locks: &[Lock]) -> bool {
    let fates = locks.iter().map(|lock| settle(shards, shard, lock));
    join_all(fates)
        .await
        .into_iter()
        .all(|fate| matches!(fate, Some(Fate::Open | Fate::Decided(Decided::Aborted))))
}

#[cfg(test)]
mod tests;
