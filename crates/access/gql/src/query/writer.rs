//! Changing a graph as someone who may not see or change all of it.
//!
//! What they ask for is found in what they see, as if the rest were not there,
//! and what comes of it is written down ([`Wrote`]). Only then is it done to
//! the graph as it is, in the same order:
//!
//! 1. it is permitted by the graph as it was: whatever they delete, take a label
//!    off or write a property of;
//! 2. whether it can be done depends on nothing that they do not see, as far as
//!    an error would tell them of that ([`unwitting`]);
//! 3. it is done, which takes along what they do not see: the hidden edges of a
//!    vertex that goes, and the defaults of hidden columns;
//! 4. it is permitted by the graph as it is then: whatever they made, gave a
//!    label or wrote a property of;
//! 5. all of it keeps to the tables. Where it does not, they hear why only if
//!    they see all of the table.

mod permits;
mod unwitting;
mod wrote;

use std::collections::BTreeMap;

use leaph_gql::Value;

use self::permits::Wants;
use self::wrote::Wrote;
use crate::catalog::mark::Mark;
use crate::catalog::permit::Allowed;
use crate::catalog::permit::visible::Visible;
use crate::catalog::permit::writable::Writable;
use crate::catalog::table::{Column, Rows, Table};
use crate::catalog::{Catalog, Named};
use crate::plan::lower::unseen_presets;
use crate::query::answer::{Answered, Unplaced};
use crate::query::edit::{Draft, Edit};
use crate::run::change::replay::replay;
use crate::run::facts::Facts;
use crate::run::facts::deeds::Deed;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};
use crate::spread::viewed::{Judge, View, Viewed};

/// What someone sees of a graph and may change of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    view: View,
    writable: Writable,
    /// The names of all of the graph.
    whole: Catalog,
}

/// What an [`Edit`] of a [`Writer`] came to.
#[derive(Debug)]
pub struct Ran<'run, G> {
    answer: Answered<Unplaced>,
    mark: Option<Mark>,
    draft: Draft<'run, G>,
}

impl<'run, G: Graph> Ran<'run, G> {
    /// As [`Edited::mark`](crate::Edited::mark).
    #[must_use]
    pub const fn mark(&self) -> Option<Mark> {
        self.mark
    }

    /// What it found as an answer, and the graph as it leaves it.
    #[must_use]
    pub fn into_parts(self) -> (Answered<Unplaced>, Draft<'run, G>) {
        (self.answer, self.draft)
    }
}

/// What someone found in what they see, and did to it.
struct Done {
    answer: Answered<Unplaced>,
    mark: Option<Mark>,
    deeds: Vec<Deed>,
    /// What is to be permitted once it is done to all of the graph.
    after: Wants,
}

impl Writer {
    /// What `allowed` lets see and change of a graph whose names are those in
    /// `catalog`.
    ///
    /// They know the names that they may read or that a permit says. An [`Edit`]
    /// that writes by others is refused as [`Refused::Unlearned`], be there
    /// something of that name or not. Where [`Allowed::names`] them all,
    /// something is to go by each in the `catalog`, and they are `heard` then.
    ///
    /// [`Refused::Unlearned`]: crate::Refused::Unlearned
    #[must_use]
    pub fn new(allowed: &Allowed, catalog: &Catalog, heard: &[Named]) -> Self {
        let writable = catalog.writable(allowed, heard);
        Self {
            view: View::of(allowed, catalog, Some(&writable)),
            whole: catalog.clone(),
            writable,
        }
    }

    /// The names that they know, for an [`Edit`] of theirs to go by.
    #[must_use]
    pub const fn catalog(&self) -> &Catalog {
        self.view.catalog()
    }

    /// What `edit`, which goes by [`Self::catalog`] and `parameters`, comes to
    /// after the edits of `draft`, which goes by all of the names.
    ///
    /// # Errors
    ///
    /// As [`Edit::run`], with [`Fault::Forbidden`] when they may not do it, with
    /// [`Fault::Unwitting`] when an error would tell them of what they do not
    /// see, and with [`Fault::Unfitting`] when it does not go with that.
    pub async fn run<'run, G: Graph>(
        &self,
        (edit, parameters): (&Edit, &BTreeMap<String, Value>),
        draft: Draft<'run, G>,
    ) -> Result<Ran<'run, G>, Broken<G::Error>> {
        let (graph, facts) = draft.into_run().into_parts();
        let done = Box::pin(self.done(edit, (graph, &facts))).await?;
        let mut run = Run::resumed(graph, facts);
        if !done.deeds.is_empty() {
            let unseen = unseen_presets((&self.whole, self.catalog()), parameters);
            let unseen = unseen.map_err(|_| Fault::NotKept)?;
            let replayed = Box::pin(replay(run.known(), &done.deeds, &unseen)).await;
            replayed.map_err(|broken| self.heard(broken))?;
            let after = run.known().facts();
            let judge = Judge::new((graph, Some(after)), &self.writable);
            done.after.permitted(&self.writable, &judge).await?;
            run.conform().await.map_err(|broken| self.heard(broken))?;
        }
        Ok(Ran {
            answer: done.answer,
            mark: done.mark.max(run.mark()),
            draft: Draft::from_run(run),
        })
    }

    /// What `edit` does to what they see of `graph`, of which `facts` are known
    /// and were changed, and that this is permitted.
    async fn done<G: Graph>(
        &self,
        edit: &Edit,
        (graph, facts): (&G, &Facts),
    ) -> Result<Done, Broken<G::Error>> {
        let viewed = Viewed::changed(&self.view, graph, facts);
        let found = async {
            let seen = viewed.glimpse().await?.noting();
            let mut found = edit.found(Run::resumed(&viewed, seen)).await?;
            let answer = found.unplaced(self.catalog()).await?;
            Ok::<_, Broken<G::Error>>((answer, found.mark(), found.into_run().into_facts()))
        };
        let found = Box::pin(found).await;
        // What was found without knowing what is hidden is nothing to go by, a
        // fault too.
        viewed.sure()?;
        let (answer, mark, seen) = found?;
        let deeds = seen.into_deeds();
        let wrote = Wrote::of(&deeds, self.catalog());
        let labels = viewed.seen_labels(wrote.old_vertices()).await?;
        let labels = labels.into_iter().collect();
        let [before, after] = Wants::of(&wrote, &labels);
        let judge = Judge::new((graph, Some(facts)), &self.writable);
        before.permitted(&self.writable, &judge).await?;
        let shows = |owner, property| viewed.shows(owner, property);
        let known = (&self.whole, self.view.visible());
        if unwitting::tells(known, (&wrote, &labels), shows) {
            return Err(Fault::Unwitting.into());
        }
        Ok(Done {
            answer,
            mark,
            deeds,
            after,
        })
    }

    /// `broken`, why something that they did could not be done to all of the
    /// graph, as far as they may know it.
    #[must_use]
    pub fn heard<E>(&self, broken: Broken<E>) -> Broken<E> {
        let Broken::Fault(fault) = broken else {
            return broken;
        };
        // What only tells of what they said, or was found to be theirs to know
        // before anything was done.
        let is_told = matches!(
            fault,
            Fault::Taken
                | Fault::Unordered
                | Fault::Unlaid
                | Fault::Forbidden(_)
                | Fault::Unwitting
        );
        let is_seen = matches!(&fault, Fault::Breach(breach) if self.sees_all(breach.rows()));
        Broken::Fault(if is_told || is_seen {
            fault
        } else {
            Fault::Unfitting
        })
    }

    /// Whether they see all of the table of `rows`.
    fn sees_all(&self, rows: Rows) -> bool {
        let visible = self.view.visible();
        let Some(table) = self.whole.table(rows) else {
            return false;
        };
        let mut columns = table.columns().iter().map(Column::property);
        is_seen(visible, &self.whole, rows) && columns.all(|column| shows(visible, rows, column))
    }
}

/// Whether all that is in the table of `rows` in `catalog` is seen, where that
/// is `visible`.
fn is_seen(visible: &Visible, catalog: &Catalog, rows: Rows) -> bool {
    match rows {
        Rows::Nodes(label) => visible.always_has_nodes(label),
        Rows::Edges(label) => {
            let table = catalog.table(rows);
            let mut ends = table.into_iter().flat_map(Table::ends);
            let are_seen = ends
                .all(|(from, to)| visible.always_has_nodes(*from) && visible.always_has_nodes(*to));
            let are_all = table.is_some_and(|table| !table.ends().is_empty()) && are_seen;
            visible.always_has_edges(label) && (visible.has_all_nodes() || are_all)
        }
    }
}

/// Whether each of those that is seen shows what it has under `property`.
fn shows(visible: &Visible, rows: Rows, property: oleaph_data::PropertyId) -> bool {
    match rows {
        Rows::Nodes(label) => visible.nodes_show(label, property),
        Rows::Edges(label) => visible.edge_shows(label, property),
    }
}
