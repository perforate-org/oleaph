//! What a step changes of the graph.

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::PropertyId;

use super::Slot;
use super::expr::Expr;
use crate::catalog::table::preset::Sequence;

/// A change, made for all rows at once: whatever it computes is of the
/// graph before any row changed it.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// A number for each row in each of these places, which nothing else has
    /// from the sequence beside it.
    Number(Vec<(Slot, Sequence)>),
    /// A new vertex for each row.
    Node {
        /// Where the row has it from now on.
        slot: Slot,
        /// Its labels.
        labels: Vec<NodeLabel>,
        /// Its properties.
        properties: Vec<(PropertyId, Expr)>,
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
        /// Its properties.
        properties: Vec<(PropertyId, Expr)>,
    },
    /// Other labels or properties for the vertices and edges in these places.
    Rewrite(Vec<(Slot, Rewrite)>),
    /// The vertices and edges in these places are gone.
    Delete(Vec<(Slot, Leaving)>),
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
    /// Its unique properties, no one of which a row may share with another. A
    /// NULL is shared with none.
    Keys(Vec<Expr>, Met),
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
    /// All of its properties: it keeps no others.
    Properties(Vec<(PropertyId, Expr)>),
    /// A label it has from now on.
    Label(NodeLabel),
    /// The same, of a vertex that is to be there: a row that has none is
    /// refused.
    Enlist(NodeLabel),
    /// A label it no longer has.
    Unlabel(NodeLabel),
}

impl Change {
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
