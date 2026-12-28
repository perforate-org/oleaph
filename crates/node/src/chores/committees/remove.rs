//! Finding which shards a directory of spaces removed, for the node to delete.
//!
//! The directory removes a shard that it had [founded](super::found) once no
//! space is there and all it held is erased ([`removing`]). A replica of the
//! shard cannot tell: the shard follows the directory no further than its
//! members do, and they stop one by one. So each node asks the
//! directory itself, by the committee that the shard it was founded beside
//! believes, and deletes its own on the proof that the directory notes it.

use std::collections::BTreeMap;

use oleaph_charter::Keeps;
use oleaph_meta::tenants::removing;
use oleaph_shard::ShardId;
use oleaph_storage::{End, Span};

use super::endorse::read;
use crate::charter::Committees;
use crate::{Net, client};

/// Those of `founded`, each with the shard it was founded beside, that their
/// directories removed, as the members of those prove. A shard keeps what
/// `shared` says.
pub async fn removed(
    net: Net<'_>,
    committees: &Committees,
    shared: &BTreeMap<ShardId, Keeps>,
    founded: &BTreeMap<ShardId, ShardId>,
) -> Vec<ShardId> {
    let mut beside: BTreeMap<ShardId, Vec<ShardId>> = BTreeMap::new();
    for (shard, parent) in founded {
        beside.entry(*parent).or_default().push(*shard);
    }
    let mut removed = Vec::new();
    for (parent, shards) in beside {
        let (Some(Keeps::Shared(rules)), Some(replica)) =
            (shared.get(&parent), committees.get(&parent))
        else {
            continue;
        };
        let spans = shards.iter().filter_map(|shard| {
            let key = removing::key(*shard);
            let end = End::Before([&key, [0].as_slice()].concat());
            Span::new(key, end)
        });
        let spans: Vec<_> = spans.collect();
        let from = (&**replica, rules.directory());
        // One that nobody proves now is looked for again on the next round.
        let Some(entries) = read(committees, &client(net), from, &spans).await else {
            continue;
        };
        let is_noted = |shard: &ShardId| {
            let key = removing::key(*shard);
            entries.iter().any(|(noted, _)| *noted == key)
        };
        removed.extend(shards.into_iter().filter(is_noted));
    }
    removed
}
