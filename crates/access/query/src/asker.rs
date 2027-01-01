//! Who asks a space something.

use std::borrow::Cow;
use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_gql::{Allowed, Catalog, Heeded, SubGraph};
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
    /// One who signed, and sees and does what they were granted alone: nothing,
    /// where nobody ever granted anything.
    Granted(Principal),
    /// The same, one who signed what they ask: it is done once, however often
    /// it comes, as this delivery of it says.
    Signed(Principal, Delivery),
}

impl Asker {
    /// What they were granted by `grants`; `None` when that is anything they
    /// ask for, or nobody ever granted anything.
    fn granted<'g>(&self, grants: &'g Grants) -> Option<Cow<'g, Allowed>> {
        match self {
            Self::Trusted(_) => None,
            Self::Caller(caller) => grants.of(caller.as_ref()),
            Self::Granted(caller) => Some(grants.of(Some(caller)).unwrap_or_default()),
            Self::Signed(caller, _) => grants.of(Some(caller)),
        }
    }

    /// What tells what they ask from all else, if it is to be done once.
    pub(crate) const fn delivery(&self) -> Option<Delivery> {
        match self {
            Self::Trusted(_) | Self::Caller(_) | Self::Granted(_) => None,
            Self::Signed(_, delivery) => Some(*delivery),
        }
    }
}

/// What one is allowed whom all is open to that is there by `catalog`; `None` where
/// that is all that the graph has.
pub(crate) fn but_discarded(catalog: &Catalog) -> Option<Allowed> {
    let mut discarded = catalog.discarded();
    discarded.next().map(|_| SubGraph::default().allowed())
}

/// Who asks, and of what.
#[derive(Debug, Clone)]
pub(crate) struct Asking {
    asker: Asker,
    /// The part of the graph that is all there is to them; `None` for all of
    /// it.
    within: Option<Arc<SubGraph>>,
}

impl Asking {
    /// `asker`, of all of a graph.
    pub(crate) const fn new(asker: Asker) -> Self {
        let within = None;
        Self { asker, within }
    }

    /// The same, of `within` alone.
    pub(crate) fn within(&self, within: Option<&SubGraph>) -> Self {
        Self {
            asker: self.asker,
            within: within.cloned().map(Arc::new),
        }
    }

    /// Who asks.
    pub(crate) const fn asker(&self) -> &Asker {
        &self.asker
    }

    /// The part of the graph that they ask, unless it is all of it.
    pub(crate) fn part(&self) -> Option<&SubGraph> {
        self.within.as_deref()
    }

    /// What they see by `grants`; `None` when that is anything. Where nobody
    /// ever granted anything, others see all.
    pub(crate) fn sees<'g>(&self, grants: &'g Grants) -> Option<Cow<'g, Allowed>> {
        let granted = self.asker.granted(grants);
        let Some(within) = self.part() else {
            return granted;
        };
        Some(Cow::Owned(granted.map_or_else(
            || within.allowed(),
            |granted| within.of(&granted),
        )))
    }

    /// What they may see and do by `grants`; `None` when that is anything.
    /// Where nobody ever granted anything, others see all and change nothing.
    pub(crate) fn may(&self, grants: &Grants) -> Option<Allowed> {
        let granted = match self.asker {
            Asker::Trusted(_) => return self.part().map(SubGraph::allowed),
            Asker::Caller(_) | Asker::Granted(_) | Asker::Signed(..) => self.asker.granted(grants),
        };
        let granted = granted.map_or_else(Allowed::to_read, Cow::into_owned);
        Some(match self.part() {
            None => granted,
            Some(within) => within.of(&granted),
        })
    }
}
