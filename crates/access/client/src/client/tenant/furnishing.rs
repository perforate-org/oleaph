//! What the apps of a space that moves are made of, on its way ahead of it.
//!
//! The shard that takes a space runs its apps from the moment it is there, so
//! it takes no chunk of keys that names a body before it holds the parts of
//! that. It takes a part from anyone who shows that the space's apps are made
//! of it on the shard that gives the space, by the word of that shard's
//! committee ([`Makeup`]).

use std::collections::BTreeSet;
use std::future::Future;

use oleaph_bft::dag::Recollection;
use oleaph_bft::{Grounds, Makeup, Tenant};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Backed, Command, Digest, Install, Installed, Lacked, Manifest, Packed, Prefix, Span, Window,
};

use super::Lodges;
use crate::direct::installs::part_held;
use crate::remote::{Call, Parted, Parting, Reply, Request};

/// Where the apps of a space come from that moves.
pub(super) trait Furnished: Sync {
    /// What `key` holds there, and what proves that; `None` when nothing does.
    fn held(&self, key: &[u8]) -> impl Future<Output = Option<(Grounds, Vec<u8>)>> + Send;

    /// The part of `digest`, packed over no other: the shard that takes it may
    /// not hold that.
    fn whole(&self, digest: Digest) -> impl Future<Output = Option<Packed>> + Send;
}

/// The shard that gives a space, as a client asks it.
pub(super) struct Giver<'client, C> {
    client: &'client C,
    shard: ShardId,
}

impl<'client, C> Giver<'client, C> {
    pub(super) const fn new(client: &'client C, shard: ShardId) -> Self {
        Self { client, shard }
    }
}

impl<C: Lodges> Furnished for Giver<'_, C> {
    async fn held(&self, key: &[u8]) -> Option<(Grounds, Vec<u8>)> {
        let window = Window::from(Span::only(key));
        let shown = self.client.proven(self.shard, vec![window], |_| true).await;
        let (grounds, entries) = shown?;
        let (_, value) = entries.into_iter().next()?;
        Some((grounds, value))
    }

    async fn whole(&self, digest: Digest) -> Option<Packed> {
        let packed = part_held(self.client, self.shard, digest).await?;
        let base = match packed.base() {
            Some(named) => Some(part_held(self.client, self.shard, named).await?),
            None => None,
        };
        flat(digest, packed, base)
    }
}

impl Furnished for Recollection {
    async fn held(&self, key: &[u8]) -> Option<(Grounds, Vec<u8>)> {
        let value = self.value(key).ok()??;
        let grounds = self.show(&Span::only(key).into()).ok()??;
        Some((grounds, value))
    }

    async fn whole(&self, digest: Digest) -> Option<Packed> {
        let packed = self.part(digest)?;
        let base = match packed.base() {
            Some(named) => Some(self.part(named)?),
            None => None,
        };
        flat(digest, packed, base)
    }
}

/// Brings the shard `taker` what it lacks of the parts of the apps that
/// `tenant`, which it takes, has in `giver`, as far as it gets.
pub(super) async fn furnish<C: Lodges>(
    client: &C,
    (tenant, taker): (Tenant, ShardId),
    giver: &impl Furnished,
) {
    let area = tenant.prefix();
    // One without the key has no apps.
    let Some((grounds, made)) = giver.held(&Installed::made_of(&area)).await else {
        return;
    };
    let Ok(made) = Makeup::from_bytes(&made) else {
        return;
    };
    let named: BTreeSet<Digest> = made
        .manifests()
        .flat_map(Manifest::parts)
        .copied()
        .collect();
    let named: Vec<_> = named.into_iter().collect();
    for part in lacked(client, (taker, &area), named).await {
        let Some(packed) = giver.whole(part).await else {
            return;
        };
        let install = Install::Within {
            area: area.clone(),
            install: Box::new(Install::Part(packed)),
        };
        let Ok(command) = Command::Install(install).encode() else {
            return;
        };
        let brought = client.submit(taker, command.payload().to_vec(), Some(&grounds));
        if brought.await.as_ref().and_then(super::committed).is_none() {
            return;
        }
    }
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

/// The part of `digest`, which is `packed` over `base` if over any, packed over
/// none.
fn flat(digest: Digest, packed: Packed, base: Option<Packed>) -> Option<Packed> {
    let Some(base) = base else {
        return Some(packed);
    };
    let backed = Backed::found(packed, |_| Ok::<_, std::convert::Infallible>(Some(base)));
    let Ok(backed) = backed;
    let part = backed?.unpack().ok()?;
    digest.names_component(&part).then(|| Packed::new(&part))
}
