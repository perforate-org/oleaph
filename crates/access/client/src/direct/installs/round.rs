//! In which order the shards of a space are told of a change to its apps.

use std::collections::BTreeSet;

use oleaph_shard::{Shard, ShardId};
use oleaph_storage::AppName;

use super::untold;

/// The shards of a space that were told of a change to its apps so far.
#[derive(Debug, Default)]
pub(super) struct Round {
    told: BTreeSet<ShardId>,
    /// What the keys of the app begin with that the change installs: it is set
    /// up on the shard of the first, as it is installed there.
    area: Option<Vec<u8>>,
    /// The shard that was told to set it up.
    set_up: Option<ShardId>,
}

impl Round {
    /// That of a change that installs `app`, or of one that installs none.
    pub(super) fn of(app: Option<&AppName>) -> Self {
        Self {
            area: app.map(AppName::area),
            ..Self::default()
        }
    }

    /// The one of `shards`, the shards of the space as they are now, to tell
    /// next: one that split off meanwhile may have done so before the other was
    /// told. `None` once none is left. `holder` says which has a key.
    ///
    /// The others let an app take calls at once. So the shard that sets it up
    /// goes first; and last again, where the key went to another meanwhile.
    pub(super) fn next(
        &mut self,
        shards: &[Shard],
        holder: impl FnOnce(&[u8]) -> Option<ShardId>,
    ) -> Option<ShardId> {
        let sets_up = self.area.as_deref().and_then(holder);
        let first = sets_up.filter(|_| sets_up != self.set_up);
        if first.is_some() {
            self.set_up = first;
        }
        let next = first.or_else(|| untold(shards, &self.told))?;
        let _first = self.told.insert(next);
        Some(next)
    }
}
