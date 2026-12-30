//! Calls of apps that only read, answered by the node that the client runs in.

use oleaph_shard::Shard;
use oleaph_storage::{Call, Reads, Version};

use super::Direct;
use crate::remote::{Reply, Request};
use crate::shards::Shards;

/// What the node that the client of `direct` runs in says that `call` of an
/// app, which only reads, comes to as of version `at` of the shard `held`,
/// which its replica applied.
///
/// `None` unless the app chose [`Reads::OneNode`], or when the node has no
/// reply to it: the members are to agree on one then.
pub(super) async fn alone<S: Shards>(
    direct: Direct<'_, S>,
    (held, at): &(Shard, Version),
    call: &Call,
) -> Option<Reply> {
    let host = match direct.reads {
        Reads::OneNode => direct.shards.host()?,
        Reads::Agreed | _ => return None,
    };
    let query = Request::Shard(held.id(), direct.asking(*at, call)?);
    let reply = direct.shards.ask_one(host, query).await;
    reply.filter(|reply| matches!(reply, Reply::Applied(_)))
}
