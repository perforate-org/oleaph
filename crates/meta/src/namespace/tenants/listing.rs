//! What a directory tells the shards that follow it ([`Listings`]).
//!
//! Each believes the others' committees as the directory tells of them, and
//! hands on the shards its own committee [founded](super::founding).
//!
//! [`Listings`]: crate::global::Listings

use oleaph_bft::{Granted, Listing, Peers};
use oleaph_shard::ShardId;
use oleaph_storage::{NamespaceId, Span};

use super::standings::{self, Told};
use super::{Unlistable, founding};

/// The spans of all that the directory says to the shard `here`: where its
/// shards stand, and which were born beside that one.
pub(crate) fn spans(here: ShardId) -> impl Iterator<Item = Option<Span>> {
    standings::spans()
        .into_iter()
        .chain([founding::births(here)])
}

/// What `entries` list for a shard that follows the directory, if they hold
/// what a directory says in its [`spans`] for that: the committees of its
/// shards, and those it is to hand on. It grants nothing.
pub(crate) fn read(entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Option<Listing>, Unlistable> {
    let mut said = None;
    let mut peers = Peers::none();
    let mut births = Vec::new();
    for (key, bytes) in entries {
        match standings::told(key, bytes)? {
            Some(Told::Said(often)) => said = Some(often),
            Some(Told::Stands(shard, standing)) => {
                peers = peers
                    .with(shard, standing.vouchers().clone())
                    .keeping(shard, NamespaceId::DEFAULT);
            }
            None => births.extend(founding::birth(key, bytes)?),
        }
    }
    Ok(said.map(|said| {
        let listing = Listing::new(said, peers, Granted::default());
        births.into_iter().fold(listing, |listing, (shard, since)| {
            listing.founding(shard, since)
        })
    }))
}
