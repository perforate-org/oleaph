//! Who asks a space something.

use std::borrow::Cow;

use oleaph_crypto::Principal;
use oleaph_gql::{Allowed, Heeded};
use oleaph_grants::Grants;
use oleaph_storage::Delivery;

/// Who asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asker {
    /// One whom the space is open to: all of it, and whether anybody hears what
    /// they have others told.
    Trusted(Heeded),
    /// One who sees and does what they were granted: who they are, if they
    /// signed.
    Caller(Option<Principal>),
    /// The same, one who signed what they ask: it is done once, however often
    /// it comes, as this delivery of it says.
    Signed(Principal, Delivery),
}

impl Asker {
    /// What they may see and do by `grants`; `None` when that is anything.
    /// Where nobody ever granted anything, others see all and change nothing.
    pub(crate) fn may(&self, grants: &Grants) -> Option<Allowed> {
        let caller = match self {
            Self::Trusted(_) => return None,
            Self::Caller(caller) => caller.as_ref(),
            Self::Signed(caller, _) => Some(caller),
        };
        let allowed = grants.of(caller).map(Cow::into_owned);
        Some(allowed.unwrap_or_else(Allowed::to_read))
    }

    /// What tells what they ask from all else, if it is to be done once.
    pub(crate) const fn delivery(&self) -> Option<Delivery> {
        match self {
            Self::Trusted(_) | Self::Caller(_) => None,
            Self::Signed(_, delivery) => Some(*delivery),
        }
    }
}
