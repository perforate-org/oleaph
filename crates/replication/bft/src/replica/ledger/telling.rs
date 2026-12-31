//! What a height tells the nodes that keep answers up to date.

use oleaph_shard::Shard;
use oleaph_storage::Version;
use oleaph_watches::Watches;

use super::{Ledger, moment};

/// Where a ledger stood before a height.
#[derive(Debug)]
pub(crate) struct Stood {
    shard: Shard,
    version: Version,
}

impl Ledger {
    /// Where it stands, for [`Ledger::announce`] once the next height ran.
    pub(crate) fn stands(&self) -> Stood {
        Stood {
            shard: self.shard().clone(),
            version: self.state.kv().version(),
        }
    }

    /// Has `watches` tell whoever watches it of what changed since it
    /// `stood` so: before the state is [named](Ledger::name). They may hear of
    /// what the heights before changed again, if none of those named theirs.
    ///
    /// Nobody watches any more when it gave keys away or took some, or when
    /// what is installed changed: what an app answers changes with the app.
    pub(crate) fn announce(&self, watches: &Watches, stood: &Stood) {
        if *self.shard() != stood.shard || self.touched.installed_past(stood.version) {
            watches.lose();
            return;
        }
        let newest = self.state.kv().version();
        let first = Version::new(stood.version.get().saturating_add(1));
        if first > newest {
            return;
        }
        let Some(mut noting) = watches.noting_all(first..=newest) else {
            return;
        };
        for key in self.touched.written() {
            noting.key(key);
        }
        // None of them is of before the height.
        let since = moment(self.receipts.now());
        noting.settle(self.state.touched(stood.version), since);
    }
}
