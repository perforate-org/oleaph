//! When a node looks at its shards' outboxes: every [`EVERY`], and, for a
//! BFT shard, as soon as its ledger moves.
//!
//! An app's message to another shard waits in its shard's outbox until a
//! member carries it there on the committee's word, which comes with a move
//! of the ledger. The looks run in a task of their own: the node's other
//! chores wait for other nodes, and a message is not to wait for them.

use std::collections::BTreeSet;
use std::future::pending;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt as _, StreamExt as _};
use oleaph_net::{Inbox, Replicas};
use oleaph_shard::ShardId;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::wake::Waking;
use super::{EVERY, Sending};
use crate::charter::Committees;

/// How long a look at a BFT shard whose ledger moved waits after the one
/// before: a busy ledger moves more often than there is something to look for.
const APART: Duration = Duration::from_millis(5);

/// The looks at the outboxes, which stop when this is dropped.
#[derive(Debug)]
pub struct Rounds {
    task: JoinHandle<()>,
    /// Told of the end of each round over every shard.
    ended: watch::Receiver<()>,
}

impl Rounds {
    /// Starts looking at the outboxes of the shards led in `inbox`'s store and of
    /// the BFT shards of `replicas`, for `sending` to send what they await.
    #[must_use]
    pub fn start(sending: Sending, inbox: Inbox, replicas: Replicas) -> Self {
        let (ends, ended) = watch::channel(());
        let task = tokio::spawn(look(sending, inbox, replicas, ends));
        Self { task, ended }
    }

    /// Has [`Rounds::ended`] tell only of rounds that end from now on.
    pub fn skip(&mut self) {
        self.ended.mark_unchanged();
    }

    /// Waits for the end of the next round over every shard.
    pub async fn ended(&mut self) {
        if self.ended.changed().await.is_err() {
            // No round comes any more.
            pending::<()>().await;
        }
    }
}

impl Drop for Rounds {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Looks for good, and tells `ends` of each round over every shard.
async fn look(mut sending: Sending, inbox: Inbox, replicas: Replicas, ends: watch::Sender<()>) {
    let waking = Waking::default();
    let mut every = tokio::time::interval(EVERY);
    let mut moves = Moves::default();
    loop {
        tokio::select! {
            _at = every.tick() => {
                let committees = replicas.all();
                moves.watch(&committees);
                sending.look(&inbox);
                sending.share(&committees);
                waking.look(&committees);
                ends.send_replace(());
            }
            shards = moves.next() => {
                let mut committees = replicas.all();
                committees.retain(|shard, _| shards.contains(shard));
                // The wait for the next move begins before the look, so that
                // it misses none.
                moves.watch(&committees);
                sending.share(&committees);
                waking.look(&committees);
                tokio::time::sleep(APART).await;
            }
        }
    }
}

/// The waits for the ledgers of BFT shards to move, one for each.
#[derive(Default)]
struct Moves {
    waits: FuturesUnordered<BoxFuture<'static, (ShardId, Moved)>>,
    watched: BTreeSet<ShardId>,
}

/// How a wait for a ledger to move ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// It moved.
    On,
    /// Its replica stopped.
    Stopped,
}

impl Moves {
    /// Waits for the ledger of each of `committees` to move, unless it does
    /// already.
    fn watch(&mut self, committees: &Committees) {
        for (shard, replica) in committees {
            self.wait(*shard, || replica.moves());
        }
    }

    /// Waits for the ledger of `shard` to move, as what `begin` begins tells,
    /// unless it does already.
    fn wait<F, E>(&mut self, shard: ShardId, begin: impl FnOnce() -> F)
    where
        F: Future<Output = Result<(), E>> + Send + 'static,
    {
        if self.watched.insert(shard) {
            let wait = begin().map(move |moved| {
                let moved = moved.map_or(Moved::Stopped, |()| Moved::On);
                (shard, moved)
            });
            self.waits.push(wait.boxed());
        }
    }

    /// The shards whose ledgers moved, once one did: none, if all that ended
    /// were waits for replicas that stopped.
    async fn next(&mut self) -> BTreeSet<ShardId> {
        let Some(first) = self.waits.next().await else {
            return pending().await;
        };
        let more = std::iter::from_fn(|| self.waits.next().now_or_never().flatten());
        let ended: Vec<_> = std::iter::once(first).chain(more).collect();
        for (shard, _) in &ended {
            let _watched = self.watched.remove(shard);
        }
        let on = ended.into_iter().filter(|(_, moved)| *moved == Moved::On);
        on.map(|(shard, _)| shard).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::future::ready;

    use futures_util::FutureExt as _;
    use oleaph_shard::ShardId;
    use tokio::sync::oneshot;

    use super::Moves;

    #[test]
    fn the_shards_whose_ledgers_moved_are_told_together_and_waited_for_again() {
        let mut moves = Moves::default();
        assert_eq!(moves.next().now_or_never(), None, "nothing to wait for");
        let [one, two, three] = [1, 2, 3].map(ShardId::new);
        let (tell, told) = oneshot::channel::<()>();
        moves.wait(one, || told);
        moves.wait(one, || ready(Err(())));
        assert_eq!(moves.next().now_or_never(), None, "it waits already");
        moves.wait(two, || ready(Ok::<_, ()>(())));
        moves.wait(three, || ready(Err(())));
        tell.send(()).expect("heard");
        let first = moves.next().now_or_never();
        assert_eq!(first, Some(BTreeSet::from([one, two])), "one stopped");
        assert_eq!(moves.next().now_or_never(), None, "told once");
        for shard in [one, three] {
            moves.wait(shard, || ready(Ok::<_, ()>(())));
        }
        let again = moves.next().now_or_never();
        assert_eq!(again, Some(BTreeSet::from([one, three])));
    }
}
