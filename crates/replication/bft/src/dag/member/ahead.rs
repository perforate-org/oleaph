//! What a member learns of the epochs after the one it sits in, before it
//! goes on to them.

use crate::checkpoint::Succession;
use crate::committee::Vouchers;
use crate::dag::Config;
use crate::view::Epoch;

/// How the epoch a member sits in ended, and how each after it did, as far
/// as others showed it, with who decides after each: it takes the state one
/// of those committees holds.
#[derive(Debug, Default)]
pub(super) struct Ahead {
    chain: Vec<(Succession, Vouchers)>,
}

impl Ahead {
    /// Whether it knows of no later epoch.
    pub(super) const fn is_empty(&self) -> bool {
        self.chain.is_empty()
    }

    /// The last epoch it knows of, if it knows of a later one, and who
    /// decides that.
    pub(super) fn last(&self) -> Option<(Epoch, &Vouchers)> {
        let (succession, vouchers) = self.chain.last()?;
        Some((succession.epoch(), vouchers))
    }

    /// Learns of `succession`, if a quorum of the committee of the last
    /// epoch it knows of, that of the member of `config` if of no later
    /// one, says that this ended so. Returns who decides next then.
    pub(super) fn learn(&mut self, config: &Config, succession: &Succession) -> Option<Vouchers> {
        let own = (config.epoch(), config.vouchers());
        let (epoch, vouchers) = self.last().unwrap_or(own);
        let next = succession.follow(vouchers, epoch).ok()?;
        self.chain.push((succession.clone(), next.clone()));
        Some(next)
    }

    /// How each epoch up to `epoch` began, in order.
    pub(super) fn until(&self, epoch: Epoch) -> Vec<Succession> {
        let known = self.chain.iter().map(|(succession, _)| succession);
        let until = known.filter(|succession| succession.epoch() <= epoch);
        until.cloned().collect()
    }
}
