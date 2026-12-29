//! What the apps of a space that moves are made of, on its way ahead of it.
//!
//! The shard that takes a space runs its apps from the moment it is there, so
//! it takes no chunk of keys that names a body before it holds the parts of
//! that. It takes a part from anyone who shows that the space's apps are made
//! of it on the shard that gives the space, by the word of that shard's
//! committee ([`Makeup`]).

use std::collections::BTreeSet;

use oleaph_bft::{Makeup, Tenant};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Backed, Command, Digest, Install, Installed, Lacked, Manifest, Packed, Prefix, Span, Window,
};

use super::Lodges;
use crate::direct::installs::part_held;
use crate::remote::{Call, Parted, Parting, Reply, Request};

/// Brings the shard that takes `tenant` what it lacks of the parts of the
/// apps that the space has where it is, from the first of `shards` to the
/// second: whether that has them all now, as far as `client` learned.
pub(super) async fn furnish<C: Lodges>(
    client: &C,
    tenant: Tenant,
    [giver, taker]: [ShardId; 2],
) -> bool {
    let area = tenant.prefix();
    let key = Installed::made_of(&area);
    let window = Window::from(Span::only(&key));
    let shown = client.proven(giver, vec![window], |_| true).await;
    let Some((grounds, entries)) = shown else {
        return false;
    };
    let Some((_, made)) = entries.first() else {
        // It has no apps.
        return true;
    };
    let Ok(made) = Makeup::from_bytes(made) else {
        return false;
    };
    let named: BTreeSet<Digest> = made
        .manifests()
        .flat_map(Manifest::parts)
        .copied()
        .collect();
    let named: Vec<_> = named.into_iter().collect();
    for part in lacked(client, (taker, &area), named).await {
        let Some(packed) = whole(client, giver, part).await else {
            return false;
        };
        let install = Install::Within {
            area: area.clone(),
            install: Box::new(Install::Part(packed)),
        };
        let Ok(command) = Command::Install(install).encode() else {
            return false;
        };
        let brought = client.submit(taker, command.payload().to_vec(), Some(&grounds));
        if brought.await.as_ref().and_then(super::committed).is_none() {
            return false;
        }
    }
    true
}

/// Which of `parts` the shard `taker` lacks for the space of `area`, as the
/// first of its members to answer says: every one when none does.
async fn lacked<C: Lodges>(
    client: &C,
    (taker, area): (ShardId, &Prefix),
    parts: Vec<Digest>,
) -> Vec<Digest> {
    for member in client.holders(taker).unwrap_or_default() {
        let parts = parts.clone();
        let asked = Call::Parting(Parting::Lacking { app: None, parts });
        let asked = Call::Within(area.clone(), Box::new(asked));
        let told = client.ask_one(member, Request::Shard(taker, asked)).await;
        if let Some(Reply::Parted(Parted::Lacking(lacked))) = told {
            return lacked.into_iter().map(Lacked::part).collect();
        }
    }
    parts
}

/// The part of `digest` that `giver` holds, packed over no other: the shard
/// that takes it may not hold that.
async fn whole<C: Lodges>(client: &C, giver: ShardId, digest: Digest) -> Option<Packed> {
    let packed = part_held(client, giver, digest).await?;
    let Some(named) = packed.base() else {
        return Some(packed);
    };
    let base = part_held(client, giver, named).await?;
    let backed = Backed::found(packed, |_| Ok::<_, std::convert::Infallible>(Some(base)));
    let Ok(backed) = backed;
    let part = backed?.unpack().ok()?;
    digest.names_component(&part).then(|| Packed::new(&part))
}
