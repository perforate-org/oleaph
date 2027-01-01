//! Searches of the indexes a node keeps of its replicas' shards.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use oleaph_client::{Fits, Hit, Judging, Placed, Search, Wording};
use oleaph_feed::Followable;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Abort, Deadline, Searched, Unsettled};

/// What answers a client's searches on this node: the indexes the node
/// keeps of the shards it holds replicas of, outside their histories.
pub trait Searching: Send + Sync + fmt::Debug {
    /// The hits of `search` in the index this node keeps of `shard`,
    /// best first, ranked as deep as it asks.
    ///
    /// # Errors
    ///
    /// As [`Unsearched`] says.
    fn search(&self, shard: ShardId, search: &Search) -> Result<Vec<Hit>, Unsearched>;

    /// The index this node keeps of `shard`, for the calls of apps to
    /// search in.
    fn index(&self, shard: ShardId) -> Searched;
}

/// What tells on this node how well texts and vectors go with a topic, by what it
/// read of them beside its replicas.
pub trait Scoring: Send + Sync + fmt::Debug {
    /// The answer to `wording` as of its moment, of what `replica` holds, where
    /// nothing more commits by `pledged`.
    ///
    /// # Errors
    ///
    /// Why it could not, which the client hears.
    fn score(
        &self,
        replica: &dyn Followable,
        wording: &Wording,
        pledged: Deadline,
    ) -> Result<Told, String>;
}

/// What a node tells of how well texts or vectors go with a topic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a client hears of each")]
pub enum Told {
    /// This.
    Fits(Fits),
    /// Nothing yet: it still reads the texts of the shard.
    Unread,
    /// Nothing: its shard, which is this one now, does not have them all.
    Elsewhere(Shard),
    /// Nothing: it cannot tell what was as of the moment.
    Unsettled {
        /// Why.
        why: Unsettled,
        /// The transaction that is to be decided before.
        held: Option<Abort>,
    },
}

/// Why a node found nothing for a search.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsearched {
    /// It keeps no index of the shard: the client hears that it holds no
    /// replica of it.
    Unindexed,
    /// It could not search as asked: why, which the client hears.
    Failed(String),
}

/// What orders the passages of judged searches on this node: its judge.
pub trait Judges: Send + Sync + fmt::Debug {
    /// `judging`'s passages as this node's judge placed them, best first.
    ///
    /// # Errors
    ///
    /// Why the judge could not, which the client hears.
    fn judge<'a>(
        &'a self,
        judging: &'a Judging,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Placed>, String>> + Send + 'a>>;
}
