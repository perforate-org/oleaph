//! What a process holds of what clients send it, and how long it waits for
//! the rest.

use std::num::NonZeroUsize;
use std::sync::LazyLock;
use std::time::Duration;

pub use oleaph_shares::Full;
use oleaph_shares::{Hold, Portion};

use crate::network::Network;

/// How many bytes a process holds at once of requests it has not answered.
const MOST: usize = 512 << 20;

/// The store of this process.
static HERE: LazyLock<Store> = LazyLock::new(|| Store::of(MOST));

/// Lets this process hold `most` bytes at once of requests that it has not
/// answered.
pub fn allow_unanswered(most: NonZeroUsize) {
    HERE.0.allow(most.get());
}

/// Room for what clients sent, of which those from one network hold at most
/// half of what is left, however many they are.
#[derive(Debug, Clone)]
pub struct Store(oleaph_shares::Store<Option<Network>>);

impl Store {
    /// Room for `most` bytes.
    #[must_use]
    pub fn of(most: usize) -> Self {
        Self(oleaph_shares::Store::of(most))
    }
}

/// What a [`Store`] holds of one request, until it is dropped.
#[derive(Debug)]
pub struct Load(oleaph_shares::Load<Option<Network>>);

impl Load {
    /// Nothing yet, from `network`, in the store of this process.
    #[must_use]
    pub fn from(network: Option<Network>) -> Self {
        Self::within(&HERE, network)
    }

    /// Nothing yet, from `network`, in `store`. Those from this machine, which
    /// may be everyone's, may hold as much as is left, not half.
    #[must_use]
    pub fn within(store: &Store, network: Option<Network>) -> Self {
        let portion = network.map_or(Portion::Same, |_| Portion::Half);
        Self(store.0.load(network, portion))
    }

    /// How many bytes it holds.
    #[must_use]
    pub const fn held(&self) -> usize {
        self.0.held()
    }

    /// Nothing yet, from the same network, in the same store.
    #[must_use]
    pub fn another(&self) -> Self {
        Self(self.0.another())
    }

    /// Holds `bytes` from now on, instead of what it held.
    ///
    /// # Errors
    ///
    /// When the store has no room for that: it holds what it held.
    pub fn hold(&mut self, bytes: usize) -> Result<(), Full> {
        self.0.hold(bytes)
    }
}

impl Hold for Load {
    fn reserve(&mut self, many: usize) -> Result<(), Full> {
        self.hold(many)
    }

    fn beside(&self) -> Box<dyn Hold> {
        Box::new(self.another())
    }
}

/// How much longer one waits for the rest of something that began to arrive.
///
/// All that comes buys time, at the pace of [`Patience::PACE`], but never
/// more than [`Patience::MOST`] ahead: so neither one that stops nor one
/// that sends a byte now and then is waited for much longer than that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience(Duration);

impl Patience {
    /// The longest that nothing may come.
    pub const MOST: Duration = Duration::from_secs(60);
    /// How many bytes a second come at least, in the long run.
    pub const PACE: u32 = 4 << 10;

    /// How long it lasts if nothing comes.
    #[must_use]
    pub const fn left(self) -> Duration {
        self.0
    }

    /// What is left of it once `bytes` came after `waited`.
    #[must_use]
    pub fn after(self, waited: Duration, bytes: usize) -> Self {
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        let bought = Duration::from_secs(1)
            .saturating_mul(bytes)
            .checked_div(Self::PACE)
            .unwrap_or_default();
        let left = self.0.saturating_sub(waited).saturating_add(bought);
        Self(left.min(Self::MOST))
    }
}

impl Default for Patience {
    fn default() -> Self {
        Self(Self::MOST)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Load, Patience, Store};
    use crate::network::Network;

    //= docs/protection.md#memory-for-requests
    //# Those from the same machine as the node, as behind a proxy, together
    //# hold at most half of it all.
    //= docs/protection.md#memory-for-requests
    //# **Who holds much leaves as much again.** Those from one address or
    //# network hold at most half of what is left
    #[test]
    fn those_from_one_network_leave_more_than_this_machine() {
        let store = Store::of(900);
        let network = Network::of([192, 0, 2, 1].into());
        let mut load = Load::within(&store, network);
        assert!(load.hold(301).is_err());
        load.hold(300).unwrap();
        drop(load);
        let mut local = Load::within(&store, None);
        assert!(local.hold(451).is_err());
        local.hold(400).unwrap();
        let mut another = local.another();
        assert!(another.hold(51).is_err(), "it is of the same");
        another.hold(50).unwrap();
        assert_eq!((local.held(), another.held()), (400, 50));
    }

    #[test]
    fn how_much_this_process_holds_can_be_said() {
        let half = 256 << 20;
        assert!(
            Load::from(None).hold(half + 1).is_err(),
            "unless it is said"
        );
        Load::from(None).hold(half).unwrap();
        super::allow_unanswered(std::num::NonZeroUsize::new(900).unwrap());
        assert!(Load::from(None).hold(451).is_err());
    }

    //= docs/protection.md#memory-for-requests
    //# It may stop for 60 seconds, and what comes buys time at the pace of
    //# 4 KiB a second.
    #[test]
    fn only_what_keeps_coming_is_waited_for() {
        let second = Duration::from_secs(1);
        let new = Patience::default();
        assert_eq!(new.left(), 60 * second);
        assert_eq!(new.after(second, 0).left(), 59 * second);
        assert_eq!(new.after(3 * second, 8 << 10).left(), 59 * second);
        assert_eq!(new.after(second, usize::MAX).left(), 60 * second);
        assert_eq!(new.after(61 * second, 4 << 10).left(), second);
    }
}
