//! Where a leader last had its replicas wait for the log.

use crate::position::{Index, Term};

/// The last fence a leader proposed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Fence {
    #[default]
    None,
    /// In this term, at this index.
    At(Term, Index),
}

impl Fence {
    /// Whether it sits after `checked` in `term`. One proposed in an
    /// earlier term is before the term's first entry, or gone from the
    /// log.
    pub(super) fn after(self, term: Term, checked: Index) -> bool {
        match self {
            Self::At(fenced, at) if fenced == term => at > checked,
            Self::At(..) | Self::None => false,
        }
    }
}
