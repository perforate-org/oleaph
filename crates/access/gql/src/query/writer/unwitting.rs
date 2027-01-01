//! Whether an error would tell someone of what they do not see.
//!
//! What is declared of a table may refuse something for what else is in the
//! graph: another has the same key, no row has the key that is named, rows
//! still name one that goes. Whoever does not see all of that would learn of it
//! by trying. They are refused before, whatever there is.

use std::collections::BTreeSet;

use lara_graph::NodeLabel;
use oleaph_data::PropertyId;

use super::is_seen;
use super::permits::Labels;
use super::wrote::{Fate, Origin, Touched, Wrote};
use crate::catalog::Catalog;
use crate::catalog::index::by::By;
use crate::catalog::permit::visible::Visible;
use crate::catalog::source::Clause;
use crate::catalog::table::constraint::reference::{Action, Reference};
use crate::catalog::table::constraint::trigger::reactions::Reactions;
use crate::catalog::table::{Orphan, Rows, Table};
use crate::row::element::Owner;

/// Whether something that someone `wrote`, who saw vertices for `labels` before
/// and sees what is `visible` of a graph, whose names are all in the catalog,
/// may be refused for what they do not see. What one of those that they wrote
/// shows is for `shown` to say.
pub(super) fn tells(
    (catalog, visible): (&Catalog, &Visible),
    (wrote, labels): (&Wrote, &Labels),
    shown: impl Fn(Owner, PropertyId) -> bool,
) -> bool {
    let secrets = Secrets { catalog, visible };
    wrote.iter().any(|(owner, touched)| {
        let had = owner.vertex().and_then(|vertex| labels.get(&vertex));
        let had = had.map(Vec::as_slice).unwrap_or_default();
        let has = match owner {
            Owner::Node(_) => touched.labels(had).into_iter().map(Rows::Nodes).collect(),
            Owner::Edge(edge) => vec![Rows::Edges(edge.label())],
        };
        let shown = |property| shown(owner, property);
        let stays = touched.fate == Fate::Stays;
        stays && has.iter().any(|rows| secrets.enters(*rows, touched, shown))
            || secrets.leaves(had, touched)
    })
}

/// Whether one of `reactions` reads what `shows` says is hidden of a table that someone
/// `wrote` something in, who saw vertices for `labels` before.
pub(super) fn reacts(
    reactions: &Reactions,
    (wrote, labels): (&Wrote, &Labels),
    shows: impl Fn(Rows, PropertyId) -> bool,
) -> bool {
    wrote.iter().any(|(owner, touched)| {
        let had = owner.vertex().and_then(|vertex| labels.get(&vertex));
        let had = had.map(Vec::as_slice).unwrap_or_default();
        let mut tables = match owner {
            Owner::Node(_) => {
                let labels = touched.labels(had).into_iter().chain(had.iter().copied());
                labels.map(Rows::Nodes).collect()
            }
            Owner::Edge(edge) => vec![Rows::Edges(edge.label())],
        };
        tables.dedup();
        let mut tables = tables.into_iter();
        tables.any(|rows| reactions.read_hidden(rows, |property| shows(rows, property)))
    })
}

/// What someone does not see.
struct Secrets<'s> {
    catalog: &'s Catalog,
    visible: &'s Visible,
}

impl Secrets<'_> {
    /// Whether they see all that is in the table of `rows`, and what it has
    /// under each of `by`.
    fn are_none(&self, rows: Rows, mut by: impl Iterator<Item = PropertyId>) -> bool {
        is_seen(self.visible, self.catalog, rows)
            && by.all(|property| rows.are_shown(self.visible, property))
    }

    /// Whether something that is in the table of `rows` for what was `touched`
    /// of it may be refused for what it says there.
    fn enters(&self, rows: Rows, touched: &Touched, shown: impl Fn(PropertyId) -> bool) -> bool {
        let is_old = touched.origin == Origin::There;
        // What was there comes with all that it has.
        let comes = is_old && matches!(rows, Rows::Nodes(label) if touched.given.contains(&label));
        let says = |property: PropertyId| touched.said.contains(&property);
        let is_met = |by: &By| comes || by.properties().any(says);
        // What a clause comes to may be refused for what they said themselves,
        // and it reads what it was not shown to them.
        let is_said = |clause: &Clause| {
            let of: BTreeSet<_> = clause.properties().collect();
            let is_asked = comes || of.iter().copied().any(says);
            is_asked && !of.into_iter().all(&shown)
        };

        let table = self.catalog.table(rows);
        let mut unique = self.catalog.unique_by_any(rows);
        let mut indexes = self.catalog.indexes_of(rows);
        let mut references = table.into_iter().flat_map(Table::references);
        let mut conditions = table.into_iter().flat_map(Table::conditions);
        unique.any(|index| {
            let by = index.properties();
            (comes || by.iter().copied().any(says)) && !self.are_none(rows, by.into_iter())
        })
            || is_old && indexes.any(|index| index.clauses().any(is_said))
            || references.any(|reference| {
                is_met(reference.by()) && !self.are_none(Rows::Nodes(reference.to()), reference.key().properties())
            })
            // What it is made with is what they say, or the same each time.
            || is_old && conditions.any(|condition| is_said(condition.says()))
    }

    /// Whether what was `touched` of a vertex that `had` those labels may be
    /// refused for what else is there by them.
    fn leaves(&self, had: &[NodeLabel], touched: &Touched) -> bool {
        let goes = touched.fate == Fate::Goes;
        let is_off = |label: NodeLabel| had.contains(&label) && touched.taken.contains(&label);
        let action = |reference: &Reference| {
            if !had.contains(&reference.to()) {
                return None;
            }
            let actions = reference.actions();
            if goes || is_off(reference.to()) {
                return Some(actions.on_delete);
            }
            let mut key = reference.key().properties();
            let is_other = key.any(|property| touched.said.contains(&property));
            is_other.then_some(actions.on_update)
        };
        let mut tables = self.catalog.each_table();
        tables.any(|(rows, table)| {
            let named = table.references().iter().any(|reference| {
                action(reference).is_some_and(may_refuse)
                    && !self.are_none(rows, reference.by().properties())
            });
            let holds = table.orphan() == Orphan::Holds
                && table
                    .ends()
                    .iter()
                    .any(|(from, to)| is_off(*from) || is_off(*to))
                && !is_seen(self.visible, self.catalog, rows);
            named || holds
        })
    }
}

/// Whether something may be refused by `action` where rows name it.
const fn may_refuse(action: Action) -> bool {
    match action {
        Action::Refuse | Action::Restrict | Action::Default => true,
        Action::Cascade | Action::Null => false,
    }
}
