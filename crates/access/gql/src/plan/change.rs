//! What a step changes of the graph.

use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::ast::PropertyMapWrite;
use oleaph_data::PropertyId;

use super::Slot;
use super::expr::Expr;
use crate::catalog::Catalog;
use crate::catalog::table::preset::{Mint, Uuids};
use crate::catalog::table::sequence::Sequence;

/// What is drawn for each row, though nothing of the graph changes by it.
#[derive(Debug, Clone)]
pub(crate) enum Drawing {
    /// A UUID.
    Uuid(Uuids),
    /// A number from 0 up to 1, without 1.
    Fraction,
    /// The next number of a sequence.
    Next(Sequence),
    /// The last number that a sequence gave, or null before the first.
    Last(Sequence),
    /// The first of these, which the sequence is set to, unless either is
    /// null. It goes on after that where the second is true, else with it.
    Set(Sequence, Box<[Expr; 2]>),
    /// Nothing, an empty text, but whoever listens on the channel that the
    /// first of these names is to be told of the second.
    Notice(Box<[Expr; 2]>),
}

impl Drawing {
    /// What it computes of each row.
    pub(crate) fn exprs(&mut self) -> &mut [Expr] {
        match self {
            Self::Uuid(_) | Self::Fraction | Self::Next(_) | Self::Last(_) => &mut [],
            Self::Set(_, exprs) | Self::Notice(exprs) => &mut **exprs,
        }
    }
}

/// A change, made for all rows at once: whatever it computes is of the
/// graph before any row changed it.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// Something of its own for each row in each of these places, as beside
    /// it.
    Mint(Vec<(Slot, Mint)>),
    /// What the triggers of a table make of a row that is to be added to it. A row goes that
    /// they leave out.
    React(Made),
    /// A new vertex for each row.
    Node {
        /// Where the row has it from now on.
        slot: Slot,
        /// Its labels.
        labels: Vec<NodeLabel>,
        /// Its properties.
        properties: Fresh,
        /// What triggers made of it before, where they did.
        made: Option<Made>,
    },
    /// A new edge for each row.
    Edge {
        /// Where the row has it from now on.
        slot: Slot,
        /// The vertex it leaves.
        from: Slot,
        /// Its label.
        label: EdgeLabel,
        /// The vertex it enters.
        to: Slot,
        /// Those of its ends that are new too: there is no edge where one was left out.
        ends: Vec<Slot>,
        /// Its properties.
        properties: Fresh,
    },
    /// Other labels or properties for the vertices and edges in these places.
    Rewrite(Vec<(Slot, Rewrite)>),
    /// The vertices and edges in these places are gone.
    Delete(Vec<(Slot, Leaving)>),
    /// The vertex in the first place is the one in the second too, which is
    /// gone. With a third, it is not so yet: only the edge there is moved
    /// from the one to the other.
    Join([Slot; 2], Option<Slot>),
    /// None, unless there is something in this place: a path that an edge to
    /// add would close to a cycle.
    Close(Slot),
}

/// A row of a table that its triggers see before it is added.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    /// Where the record is of what it was to have.
    pub asked: Slot,
    /// And of what it has by them.
    pub kept: Slot,
    /// The label of the table.
    pub label: NodeLabel,
    /// The columns, by what the records call them.
    pub columns: Arc<[(String, PropertyId)]>,
}

/// What becomes of a row for which a trigger has a change not be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    /// It stays, with nothing in the place of something new.
    Kept,
    /// It goes.
    Dropped,
}

/// The properties of something new.
#[derive(Debug, Clone, Default)]
pub(crate) struct Fresh {
    /// Those that the query says.
    pub said: Vec<(PropertyId, Expr)>,
    /// The defaults of columns that it says nothing of.
    pub presets: Vec<(PropertyId, Expr)>,
}

/// What becomes of rows that were each matched with a pattern: it is made for
/// those that it did not match.
///
/// All rows are matched in the graph before the step. Of the rows without a
/// match, those that want the same made share it, so that no two rows see
/// what the other makes and their order does not matter ("MERGE SAME" of
/// Green et al., "Updating Graph Databases with Cypher", VLDB 2019).
#[derive(Debug, Clone)]
pub(crate) struct Merge {
    /// What tells what is made for one row from what is for another.
    pub apart: Apart,
    /// Makes it: changes that add something, each with its place.
    pub new: Vec<(Slot, Change)>,
    /// What is written then of the rows with a match.
    pub on_match: Vec<(Slot, Rewrite)>,
    /// And of the others.
    pub on_create: Vec<(Slot, Rewrite)>,
}

impl Merge {
    /// The places that it reads or fills, but for its expressions.
    pub(super) fn places(&self) -> Vec<Slot> {
        let new = self.new.iter().flat_map(|(slot, change)| {
            let places = change.places().into_iter();
            places.chain([*slot])
        });
        let written = self.on_match.iter().chain(&self.on_create);
        new.chain(written.map(|(slot, _)| *slot)).collect()
    }
}

/// What tells what a [`Merge`] makes for one row from what it makes for others.
#[derive(Debug, Clone)]
pub(crate) enum Apart {
    /// All that it is made with, so that rows that want the same share it.
    Whole {
        /// The vertices of the row that it goes between.
        ends: Vec<Slot>,
        /// Its properties. None of these may be NULL: what is made would
        /// match nothing.
        with: Vec<Expr>,
    },
    /// Its unique keys, each of one value or more, all of which no row may
    /// share with another. A NULL is shared with none.
    Keys(Vec<Vec<Expr>>, Met),
}

/// What becomes of a row that has a match, or shares a key with one before.
#[derive(Debug, Clone)]
pub(crate) enum Met {
    /// It is gone.
    Dropped,
    /// What it met, the vertex in this place, is written, and it stays, if it
    /// meets these conditions; else it is gone. No two rows may meet one.
    Written(Slot, Vec<Expr>),
}

/// What is written of one vertex or edge.
#[derive(Debug, Clone)]
pub(crate) enum Rewrite {
    /// A property; NULL takes it away.
    Property(PropertyId, Expr),
    /// The default of a column for what gets its label, or what is there: the
    /// query says nothing of it.
    Preset(PropertyId, Expr),
    /// All of its properties: it keeps no others.
    Properties(Vec<(PropertyId, Expr)>),
    /// What a map has by these names: all of its properties, or some.
    Map(PropertyMapWrite, Expr, Arc<Catalog>),
    /// A label it has from now on.
    Label(NodeLabel),
    /// The same, of a vertex that is to be there: a row that has none is
    /// refused.
    Enlist(NodeLabel),
    /// A label it no longer has.
    Unlabel(NodeLabel),
}

impl Rewrite {
    /// Whether it says what is to be under `property`.
    pub(super) fn says(&self, property: PropertyId) -> bool {
        match self {
            Self::Property(given, _) | Self::Preset(given, _) => *given == property,
            Self::Properties(all) => all.iter().any(|(given, _)| *given == property),
            Self::Map(..) | Self::Label(_) | Self::Enlist(_) | Self::Unlabel(_) => false,
        }
    }
}

impl Change {
    /// The places that it reads or fills, but for its expressions.
    pub(super) fn places(&self) -> Vec<Slot> {
        match self {
            Self::Mint(all) => all.iter().map(|(slot, _)| *slot).collect(),
            Self::React(Made { asked, kept, .. }) => vec![*asked, *kept],
            Self::Node { slot, made, .. } => {
                let made = made.iter().flat_map(|made| [made.asked, made.kept]);
                made.chain([*slot]).collect()
            }
            Self::Edge { slot, from, to, .. } => vec![*slot, *from, *to],
            Self::Rewrite(all) => all.iter().map(|(slot, _)| *slot).collect(),
            Self::Delete(all) => all.iter().map(|(slot, _)| *slot).collect(),
            Self::Join(nodes, edge) => nodes.iter().copied().chain(*edge).collect(),
            Self::Close(path) => vec![*path],
        }
    }

    /// It, where a vertex that gets a label is to be there.
    pub(super) fn enlist(&mut self) {
        let Self::Rewrite(all) = self else {
            return;
        };
        for (_slot, rewrite) in all {
            if let Rewrite::Label(label) = rewrite {
                *rewrite = Rewrite::Enlist(*label);
            }
        }
    }
}

/// What becomes of the edges of a vertex that goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaving {
    /// They go with it.
    WithEdges,
    /// It may have none by then.
    Bare,
}
