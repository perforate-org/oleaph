//! How far the members of a Byzantine fault tolerant shard are with the
//! body of an app's new version, which its controller asks before it has
//! the shard switch to it.
//!
//! Compiling a component takes seconds, and each member's own time. A
//! shard that switched at once would wait on it at the next call, in every
//! member alike. So the controller has the members prepare the body, waits
//! until enough of them are done, and only then has the shard switch, as
//! validators of Polkadot check a parachain's new code before it is
//! enacted. A member that lies about itself slows only itself down: a
//! quorum that says it is ready has enough honest members to go on, and
//! one that never is ready is waited for only so long.

use std::collections::{BTreeMap, BTreeSet};
use std::iter::repeat_n;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_shard::ShardId;
use oleaph_storage::{Digest, Readiness};

use crate::remote::{Call, Reply, Request};
use crate::shards::{Error, Shards};

/// How long a controller waits between two looks at the members.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// How many times it looks again before it gives up on a quorum: for five
/// minutes.
const LOOKS: usize = 600;

/// How many times it looks again for the members past a quorum: for half
/// a minute.
const LATE_LOOKS: usize = 60;

/// Waits until the members of `shard` are ready to run the body of
/// `digest`, which they were told to prepare: all that answer, or a quorum
/// once the others had their time. Shards that do not say who their
/// members are are not waited for.
///
/// # Errors
///
/// [`Error::Failed`] when the body does not run, as more members say than
/// may lie, or no quorum was ready in time.
pub(super) async fn readied<S: Shards>(
    shards: &S,
    shard: ShardId,
    digest: Digest,
) -> Result<(), Error> {
    let members = shards.holders(shard).unwrap_or_default();
    let Some(tolerance) = Tolerance::of(members.len()) else {
        return Ok(());
    };
    let mut looks = repeat_n(LOOK_AGAIN, LOOKS);
    let mut late_looks = repeat_n(LOOK_AGAIN, LATE_LOOKS);
    loop {
        let round = Round::look(shards, shard, &members, digest).await;
        let (pause, otherwise) = match round.standing(tolerance) {
            Standing::Unfit => (None, Err("the shard's members cannot run the app")),
            Standing::All => (None, Ok(())),
            Standing::Quorum => (late_looks.next(), Ok(())),
            Standing::Few => (
                looks.next(),
                Err("too few of the shard's members were ready to run the app in time"),
            ),
        };
        let Some(pause) = pause else {
            return otherwise.map_err(|why| Error::Failed(why.to_owned()));
        };
        shards.pause(pause).await;
    }
}

/// How the members stand together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// An honest one says the body does not run.
    Unfit,
    /// A quorum is ready, and no member that answers is not.
    All,
    /// A quorum is ready, and another member that answers is not yet.
    Quorum,
    /// Fewer than a quorum are ready.
    Few,
}

/// What each member that answered said once.
struct Round(BTreeMap<NodeId, Option<Readiness>>);

impl Round {
    /// Asks each of `members` at once.
    async fn look<S: Shards>(
        shards: &S,
        shard: ShardId,
        members: &BTreeSet<NodeId>,
        digest: Digest,
    ) -> Self {
        let asked = members.iter().map(|&member| async move {
            let reply = shards
                .ask_one(member, Request::Shard(shard, Call::Readiness(digest)))
                .await;
            match reply {
                Some(Reply::Readiness(readiness)) => Some((member, readiness)),
                Some(_) | None => None,
            }
        });
        Self(join_all(asked).await.into_iter().flatten().collect())
    }

    /// How the members of a committee of `tolerance` stand.
    fn standing(&self, tolerance: Tolerance) -> Standing {
        let say = |says: Readiness| self.0.values().filter(|&&said| said == Some(says)).count();
        let ready = say(Readiness::Ready);
        if say(Readiness::Unfit) >= tolerance.one_honest() {
            Standing::Unfit
        } else if ready < tolerance.quorum() {
            Standing::Few
        } else if ready == self.0.len() {
            Standing::All
        } else {
            Standing::Quorum
        }
    }
}
