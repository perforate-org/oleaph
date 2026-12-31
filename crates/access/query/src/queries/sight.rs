//! What of the graph someone sees.

use std::borrow::Cow;
use std::sync::Arc;

use oleaph_client::Shards;
use oleaph_gql::{Allowed, Catalog, View};
use oleaph_grants::Grants;
use oleaph_storage::Deadline;

use crate::asker::{Asking, but_discarded};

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

/// Whether a query goes by what tables say, and leaves out to look at it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Tables {
    Heeded,
    /// They may not have held yet at the moment that it is of.
    Unheeded,
}

impl Tables {
    /// The names in `catalog`, for a query that goes by them so.
    pub(super) fn of(self, catalog: &Arc<Catalog>) -> Arc<Catalog> {
        match self {
            Self::Heeded => Arc::clone(catalog),
            Self::Unheeded => Arc::new(catalog.unheeded()),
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
    /// What whoever is `asking` sees by `grants`, and by what names, those in
    /// `catalog`.
    pub(super) fn of(asking: &Asking, grants: &'g Grants, catalog: Arc<Catalog>) -> Self {
        Self::new(asking.sees(grants), catalog)
    }

    /// What `allowed` lets see, or all, by the names in `catalog`: but for what is
    /// to go with its label.
    pub(super) fn new(allowed: Option<Cow<'g, Allowed>>, catalog: Arc<Catalog>) -> Self {
        match allowed.or_else(|| but_discarded(&catalog).map(Cow::Owned)) {
            None => Self::Whole(catalog),
            Some(allowed) => {
                let view = View::new(&allowed, &catalog);
                Self::Part(allowed, Box::new(view))
            }
        }
    }

    /// Whether something goes by each name that says what is seen, in the
    /// `catalog` that this is by.
    pub(super) fn is_known(&self, catalog: &Catalog) -> bool {
        match self {
            Self::Whole(_) => true,
            Self::Part(allowed, _) => catalog.knows(allowed),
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
