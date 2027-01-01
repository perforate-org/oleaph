//! The vertices that are nearest to something by an index of what their texts mean,
//! or of their vectors.

use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::ast::CmpOp;
use oleaph_data::{PropertyId, Reading};

use super::Slot;
use super::access::compared_alone;
use super::expr::Expr;
use super::looking::Alike;
use crate::catalog::index::IndexId;

/// The vertices that are nearest to something, a few for each that is asked for.
#[derive(Debug, Clone)]
pub(crate) struct Nearest {
    /// The place of the vertex.
    pub vertex: Slot,
    /// Where goes how near it is, and how that is told.
    pub put: (Slot, Nearness),
    /// The index, and what it reads.
    pub index: IndexId,
    pub reading: Reading,
    /// What they are to be near to.
    pub to: Expr,
    /// How many of them there are to be at most.
    pub most: Expr,
    /// What is asked for once for all rows that have the same in these places.
    pub by: Vec<Slot>,
    /// Which vertices there are to choose from.
    pub among: Candidates,
}

/// How it is told how near something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Nearness {
    /// By a number that is greater the nearer it is.
    Score,
    /// By one that is smaller.
    Distance,
}

/// Which vertices a few are chosen from.
#[derive(Debug, Clone)]
pub(crate) enum Candidates {
    /// Those that the rows have.
    Rows,
    /// All of a label, which no row has yet.
    Labeled(Labeled),
}

/// The vertices of a label of which some conditions are true.
#[derive(Debug, Clone)]
pub(crate) struct Labeled {
    pub label: NodeLabel,
    /// The conditions.
    pub whose: Vec<Expr>,
    /// The properties that the index has of each.
    pub beside: Arc<[PropertyId]>,
}

/// What is asked of a property: to compare so with one of some values.
pub(crate) type Asked = (PropertyId, CmpOp, Alike);

impl Nearest {
    /// The expressions that it is made of.
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        let whose = match &mut self.among {
            Candidates::Rows => &mut [][..],
            Candidates::Labeled(labeled) => &mut labeled.whose,
        };
        [&mut self.to, &mut self.most]
            .into_iter()
            .chain(whose)
            .collect()
    }

    /// The places that it reads besides, or fills.
    pub(super) fn places(&self) -> Vec<Slot> {
        let (put, _) = self.put;
        let by = self.by.iter().copied();
        by.chain([self.vertex, put]).collect()
    }
}

impl Labeled {
    /// What the conditions ask of the vertex in `slot`, where the index has all of
    /// what they are about.
    pub(crate) fn asked(&self, slot: Slot) -> Option<Vec<Asked>> {
        let asked = compared_alone(&self.whose, slot)?;
        let mut properties = asked.iter().map(|(property, ..)| property);
        let is_there = properties.all(|property| self.beside.contains(property));
        is_there.then_some(asked)
    }
}
