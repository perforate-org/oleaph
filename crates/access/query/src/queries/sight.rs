//! Who reads, and what of the graph they see.

use std::borrow::Cow;
use std::sync::Arc;

use oleaph_client::Shards;
use oleaph_crypto::Principal;
use oleaph_gql::{Allowed, Catalog, View};
use oleaph_grants::Grants;
use oleaph_storage::Deadline;

/// Who reads.
#[derive(Debug, Clone, Copy)]
pub(super) enum Reader<'r> {
    /// One whom the namespace is open to: all of it.
    Trusted,
    /// One who sees what they were granted: who they are, if they signed.
    Caller(Option<&'r Principal>),
}

impl Reader<'_> {
    /// What they see of a graph by `grants`, and by what names, those in
    /// `catalog`.
    pub(super) fn sight(self, grants: &Grants, catalog: Arc<Catalog>) -> Sight<'_> {
        let allowed = match self {
            Self::Trusted => None,
            Self::Caller(caller) => grants.of(caller),
        };
        Sight::new(allowed, catalog)
    }
}

/// As of when they read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum When {
    /// A moment since they asked, whichever it is.
    Now,
    /// This one, which others of their queries are of too.
    Then(Deadline),
}

impl When {
    /// The moment to read as of, on `shards`.
    pub(super) fn moment<S: Shards>(self, shards: &S) -> Deadline {
        match self {
            Self::Now => shards.now(),
            Self::Then(moment) => moment,
        }
    }
}

/// What someone sees of a graph.
#[derive(Debug)]
pub(super) enum Sight<'g> {
    /// All of it, by these names.
    Whole(Arc<Catalog>),
    /// What they are allowed, and that by the names there are.
    Part(Cow<'g, Allowed>, Box<View>),
}

impl<'g> Sight<'g> {
    fn new(allowed: Option<Cow<'g, Allowed>>, catalog: Arc<Catalog>) -> Self {
        match allowed {
            None => Self::Whole(catalog),
            Some(allowed) => {
                let view = View::new(&allowed, &catalog);
                Self::Part(allowed, Box::new(view))
            }
        }
    }

    /// The names of what is seen.
    pub(super) fn names(&self) -> &Catalog {
        match self {
            Self::Whole(catalog) => catalog,
            Self::Part(_, view) => view.catalog(),
        }
    }

    /// The same by the names in `newer`.
    pub(super) fn by(&self, newer: Arc<Catalog>) -> Self {
        let allowed = match self {
            Self::Whole(_) => None,
            Self::Part(allowed, _) => Some(allowed.clone()),
        };
        Self::new(allowed, newer)
    }
}
