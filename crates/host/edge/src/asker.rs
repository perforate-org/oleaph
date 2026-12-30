//! Whom requests come from, on record.

use hyper::http::Extensions;
use oleaph_doors::Network;
use oleaph_doors::senders::{Act, Senders};

/// Whom a request comes from, as far as its address tells: nobody known, if
/// that is this machine's.
///
/// Every request that an [`Entrance`](crate::Entrance) takes has it among its
/// extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Asker(Option<Network>);

impl Asker {
    /// Whoever comes from `network`.
    #[must_use]
    pub const fn from(network: Option<Network>) -> Self {
        Self(network)
    }

    /// That of the request with `extensions`: nobody known, if no entrance
    /// took it.
    #[must_use]
    pub fn of(extensions: &Extensions) -> Self {
        extensions.get().copied().unwrap_or_default()
    }

    /// Where it comes from, if that is known: no more than that is to be
    /// counted for this machine.
    #[must_use]
    pub const fn network(self) -> Option<Network> {
        self.0
    }

    /// Puts on record that it asked for something.
    pub(crate) fn asked(self) {
        Senders::here().count(self.0, Act::Request);
    }

    /// Puts on record that what it showed to prove who it is did not hold.
    pub fn failed(self) {
        Senders::here().count(self.0, Act::Failure);
    }
}
