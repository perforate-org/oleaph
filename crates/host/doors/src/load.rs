//! What a process holds of what clients send it, and how long it waits for
//! the rest.

use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::Mutex;

use crate::network::{Network, Taken};

/// How many bytes a process holds at once of requests it has not answered.
const MOST: usize = 512 << 20;

/// The store of this process.
static HERE: LazyLock<Store> = LazyLock::new(|| Store::of(MOST));

/// Lets this process hold `most` bytes at once of requests that it has not
/// answered.
pub fn allow_unanswered(most: NonZeroUsize) {
    HERE.0.lock().most = most.get();
}

/// Room for what clients sent, of which whoever holds much leaves as much
/// again to others.
///
/// What those from one network hold is at most half of what is left. So one
/// network alone gets a third of the store, and each that comes after it a
/// third of the rest: "dynamic thresholds", as switches share their buffers
/// among their ports (Choudhury and Hahne, IEEE/ACM Transactions on
/// Networking 6(2), 1998). A bound that did not depend on what is left would
/// be too small for one alone, or soon used up by a few.
#[derive(Debug, Clone)]
pub struct Store(Arc<Mutex<Stored>>);

#[derive(Debug)]
struct Stored {
    most: usize,
    held: usize,
    taken: Taken,
}

/// The store has no room for more from where it came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Full;

impl Store {
    /// Room for `most` bytes.
    #[must_use]
    pub fn of(most: usize) -> Self {
        Self(Arc::new(Mutex::new(Stored {
            most,
            held: 0,
            taken: Taken::default(),
        })))
    }
}

impl Stored {
    /// Takes `more` bytes from `network` in. Those from this machine, which
    /// may be everyone's, may hold as much as is left, not half.
    fn take(&mut self, network: Option<Network>, more: usize) -> Result<(), Full> {
        let held = self.held.saturating_add(more);
        let left = self.most.checked_sub(held).ok_or(Full)?;
        let share = match network {
            Some(_) => left.checked_div(2).unwrap_or(0),
            None => left,
        };
        if self.taken.by(network).saturating_add(more) > share {
            return Err(Full);
        }
        self.held = held;
        self.taken.add(network, more);
        Ok(())
    }

    fn give_back(&mut self, network: Option<Network>, less: usize) {
        self.held = self.held.saturating_sub(less);
        self.taken.remove(network, less);
    }
}

/// What a [`Store`] holds of one request, until it is dropped.
#[derive(Debug)]
pub struct Load {
    store: Store,
    network: Option<Network>,
    held: usize,
}

impl Load {
    /// Nothing yet, from `network`, in the store of this process.
    #[must_use]
    pub fn from(network: Option<Network>) -> Self {
        Self::within(&HERE, network)
    }

    /// Nothing yet, from `network`, in `store`.
    #[must_use]
    pub fn within(store: &Store, network: Option<Network>) -> Self {
        Self {
            store: store.clone(),
            network,
            held: 0,
        }
    }

    /// Holds `bytes` from now on, instead of what it held.
    ///
    /// # Errors
    ///
    /// When the store has no room for that: it holds what it held.
    pub fn hold(&mut self, bytes: usize) -> Result<(), Full> {
        match bytes.checked_sub(self.held) {
            Some(0) => return Ok(()),
            Some(more) => self.store.0.lock().take(self.network, more)?,
            None => {
                let less = self.held.saturating_sub(bytes);
                self.store.0.lock().give_back(self.network, less);
            }
        }
        self.held = bytes;
        Ok(())
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        let _less = self.hold(0);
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

    use super::{Full, Load, Patience, Store};
    use crate::network::Network;

    fn network(last: u8) -> Option<Network> {
        Network::of([192, 0, 2, last].into())
    }

    /// The most that `load` can hold.
    fn most(load: &mut Load) -> usize {
        let more = (0..=10_000).take_while(|bytes| load.hold(*bytes).is_ok());
        more.last().unwrap()
    }

    //= docs/protection.md#memory-for-requests
    //# **Who holds much leaves as much again.** Those from one address or
    //# network hold at most half of what is left
    #[test]
    fn whoever_holds_much_leaves_as_much_again() {
        let store = Store::of(900);
        let mut first = Load::within(&store, network(1));
        assert_eq!(most(&mut first), 300, "a third");
        assert_eq!(first.hold(301), Err(Full));
        let mut again = Load::within(&store, network(1));
        assert_eq!(again.hold(1), Err(Full), "by all its connections");
        assert_eq!(first.held, 300, "which hold what they held");

        let mut others: Vec<_> = (2..=10)
            .map(|last| Load::within(&store, network(last)))
            .collect();
        for other in &mut others {
            assert!(most(other) > 0, "some is left to each");
        }
        drop(others);
        first.hold(100).unwrap();
        again.hold(200).unwrap();
        drop((first, again));
        assert_eq!(store.0.lock().held, 0, "all is given back");
        assert!(store.0.lock().taken.is_empty());
    }

    //= docs/protection.md#memory-for-requests
    //# Those from the same machine as the node, as behind a proxy, together
    //# hold at most half of it all.
    #[test]
    fn this_machine_may_hold_half() {
        let store = Store::of(900);
        let mut local = Load::within(&store, None);
        assert_eq!(most(&mut local), 450);
        assert_eq!(most(&mut Load::within(&store, network(1))), 150);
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
