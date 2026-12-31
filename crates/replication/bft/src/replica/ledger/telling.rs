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

impl Stood {
    /// Where `ledger` stands, for [`Self::announce`] once the next height ran.
    pub(crate) fn of(ledger: &Ledger) -> Self {
        Self {
            shard: ledger.shard().clone(),
            version: ledger.state.kv().version(),
        }
    }

    /// Has `watches` tell whoever watches `ledger` of what changed since it
    /// stood so: before the state is [named](Ledger::name). They may hear of
    /// what the heights before changed again, if none of those named theirs.
    ///
    /// Nobody watches any more when it gave keys away or took some, or when
    /// what is installed changed: what an app answers changes with the app.
    pub(crate) fn announce(&self, ledger: &Ledger, watches: &Watches) {
        if *ledger.shard() != self.shard || ledger.touched.installed_past(self.version) {
            watches.lose();
            return;
        }
        let newest = ledger.state.kv().version();
        let first = Version::new(self.version.get().saturating_add(1));
        if first > newest {
            return;
        }
        let Some(mut noting) = watches.noting_all(first..=newest) else {
            return;
        };
        for key in ledger.touched.written() {
            noting.key(key);
        }
        // None of them is of before the height.
        let since = moment(ledger.receipts.now());
        noting.settle(ledger.state.touched(self.version), since);
    }
}
