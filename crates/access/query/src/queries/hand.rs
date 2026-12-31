//! Who changes the graph, and what of it they may.

use std::sync::Arc;

use oleaph_client::{Basis, Error, Shards};
use oleaph_gql::{
    Aftermath, Allowed, Broken, Catalog, Draft, Edit, Graph, Mark, Named, Unplaced, Writer,
};
use oleaph_grants::Grants;

use crate::asker::{Asker, Asking, but_discarded};
use crate::unanswered::Unanswered;

/// Who changes the graph of a space, and by what names.
#[derive(Debug, Clone)]
pub(crate) struct Hand {
    /// All of the names.
    catalog: Arc<Catalog>,
    /// `None` for one whom all of the space is open to.
    caller: Option<Caller>,
}

/// One who does what they were granted to, or keeps to a part of the graph.
#[derive(Debug, Clone)]
struct Caller {
    /// Who may do what, by which they were let; `None` for one whom the space
    /// is open to, who keeps to a part of it.
    grants: Option<Arc<Grants>>,
    allowed: Arc<Allowed>,
    /// The names that they wrote by and may, but that they do not see.
    heard: Vec<Named>,
    writer: Arc<Writer>,
}

impl Caller {
    fn new(
        (grants, allowed): (Option<Arc<Grants>>, Arc<Allowed>),
        heard: Vec<Named>,
        catalog: &Catalog,
    ) -> Self {
        let mut writer = Writer::new(&allowed, catalog, &heard);
        if grants.is_none() {
            writer = writer.openly();
        }
        Self {
            writer: Arc::new(writer),
            grants,
            allowed,
            heard,
        }
    }

    /// One whom all of the space is open to, where not all that the graph has is
    /// there by `catalog`.
    fn of_all(catalog: &Catalog) -> Option<Self> {
        let allowed = Arc::new(but_discarded(catalog)?);
        Some(Self::new((None, allowed), Vec::new(), catalog))
    }
}

impl Hand {
    /// That of whoever is `asking`, who may do what `grants` say, in a graph
    /// whose names are those in `catalog`.
    pub(super) fn new(asking: &Asking, grants: &Arc<Grants>, catalog: Arc<Catalog>) -> Self {
        let by = (!matches!(asking.asker(), Asker::Trusted(_))).then(|| Arc::clone(grants));
        let caller = asking.may(grants).map(|allowed| {
            let allowed = Arc::new(allowed);
            Caller::new((by, allowed), Vec::new(), &catalog)
        });
        let caller = caller.or_else(|| Caller::of_all(&catalog));
        Self { catalog, caller }
    }

    /// The version of all of the names.
    pub(crate) fn version(&self) -> u64 {
        self.catalog.version()
    }

    /// How far they know the tables and indexes.
    pub(crate) fn mark(&self) -> Mark {
        self.catalog.mark()
    }

    /// Whether all of the names are those in `catalog`.
    pub(super) fn goes_by(&self, catalog: &Catalog) -> bool {
        *self.catalog == *catalog
    }

    /// Has the changes of `basis` be made only while nothing goes by a name that
    /// one of `edits` looked for in vain.
    pub(super) fn rely<S: Shards>(&self, basis: &Basis<'_, S>, edits: &[Edit]) {
        if edits.iter().any(|edit| !edit.unknown().is_empty()) {
            basis.lack_names(&self.catalog);
        }
    }

    /// The `graph`, of which they changed nothing yet.
    pub(crate) fn draft<'run, G: Graph>(&self, graph: &'run G) -> Draft<'run, G> {
        Draft::of(graph, &self.catalog)
    }

    /// The names that they know.
    pub(super) fn names(&self) -> &Catalog {
        let caller = self.caller.as_ref();
        caller.map_or(&self.catalog, |caller| caller.writer.catalog())
    }

    /// The same where the names are those in `newer`.
    pub(super) fn by(&self, newer: Arc<Catalog>) -> Self {
        self.hearing(&[], newer)
    }

    /// The same once something goes by each of `names` in `newer`, that they
    /// wrote by.
    pub(super) fn hearing(&self, names: &[Named], newer: Arc<Catalog>) -> Self {
        let caller = self.caller.as_ref().map(|caller| {
            let heard = [&caller.heard, names].concat();
            let may = (caller.grants.clone(), Arc::clone(&caller.allowed));
            Caller::new(may, heard, &newer)
        });
        let caller = caller.or_else(|| Caller::of_all(&newer));
        Self {
            catalog: newer,
            caller,
        }
    }

    /// Whether they may have something go by each of `names`.
    pub(super) fn may_name(&self, names: &[Named]) -> bool {
        let caller = self.caller.as_ref();
        caller.is_none_or(|caller| names.iter().all(|name| caller.allowed.names(name)))
    }

    /// Whether something goes by each name that says what they may.
    pub(super) fn is_known(&self) -> bool {
        let caller = self.caller.as_ref();
        caller.is_none_or(|caller| self.catalog.knows(&caller.allowed))
    }

    /// Whether they may change anything at all.
    pub(super) fn may_write(&self) -> bool {
        let caller = self.caller.as_ref();
        caller.is_none_or(|caller| caller.allowed.may_write())
    }

    /// Who may do what, as far as it is they who do that.
    pub(super) fn grants(&self) -> Option<&Arc<Grants>> {
        self.caller.as_ref()?.grants.as_ref()
    }

    /// Whoever does no more than they were granted to, or keeps to a part of the
    /// graph; `None` for one whom all of the space is open to.
    pub(super) fn writer(&self) -> Option<&Writer> {
        self.caller.as_ref().map(|caller| &*caller.writer)
    }

    /// `answer`, of which `aftermath` came, as far as they see the sequences
    /// that it is of: a row that they make may have numbers of others.
    pub(crate) fn knowing(&self, answer: Unplaced, aftermath: Aftermath) -> Unplaced {
        answer.with(if self.caller.is_some() {
            aftermath.known_in(self.names())
        } else {
            aftermath
        })
    }

    /// `why` something is not done, which is for them to know, as they are told
    /// of it.
    pub(crate) fn told(&self, why: impl Into<Unanswered>) -> Unanswered {
        why.into().told(&self.catalog)
    }

    /// `broken`, why what they did cannot be done, as far as they may know it.
    pub(super) fn heard(&self, broken: Broken<Error>) -> Broken<Error> {
        match &self.caller {
            None => broken,
            Some(caller) => caller.writer.heard(broken),
        }
    }
}
