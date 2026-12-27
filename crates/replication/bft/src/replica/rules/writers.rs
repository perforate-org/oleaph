//! Who may write to a shard.

use std::collections::BTreeSet;

use oleaph_crypto::Principal;

/// Who may write to a shard: the principals whose signed ingress apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Writers {
    /// Whoever signs.
    #[default]
    Anyone,
    /// These principals alone.
    Only(BTreeSet<Principal>),
}

impl Writers {
    /// Whether `sender` may write.
    #[must_use]
    pub fn admit(&self, sender: Principal) -> Admit {
        match self {
            Self::Anyone => Admit::Writer,
            Self::Only(writers) if writers.contains(&sender) => Admit::Writer,
            Self::Only(_) => Admit::Forbidden,
        }
    }
}

/// Whether [`Writers`] let a sender write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admit {
    /// It may.
    Writer,
    /// It may not.
    Forbidden,
}
