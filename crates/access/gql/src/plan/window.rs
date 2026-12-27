//! What is made of each row and of those around it.

use leaph_gql::ast::{Ranking, WindowFrame, WindowFunction};

use super::Slot;
use super::expr::{Expr, Fold, Order};

/// Values that are each made of a row and of the rows around it.
#[derive(Debug, Clone)]
pub(crate) struct Window {
    /// What the rows of a part have in common; all are one when empty.
    pub by: Vec<Expr>,
    /// The order of the rows of a part.
    pub order: Vec<(Expr, Order)>,
    /// The rows of a part that anyone asks for, if not all.
    pub first: Option<First>,
    /// The values, and where they are put.
    pub made: Vec<(Slot, Made)>,
}

/// The rows of a part that are numbered no higher than some number.
#[derive(Debug, Clone)]
pub(crate) struct First {
    /// How they are numbered.
    pub by: Ranking,
    /// The number, which is the same for all rows; all are asked for where it
    /// is none.
    pub most: Expr,
}

/// What is made of a row.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    /// The function.
    pub function: WindowFunction<Expr, Fold>,
    /// The rows of the part that it goes by. How far they reach is the same
    /// for all.
    pub frame: WindowFrame<Expr>,
}

impl Window {
    /// What it computes of a row.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "no function but an aggregate has a fold"
    )]
    pub(super) fn exprs(&mut self) -> Vec<&mut Expr> {
        let keys = self.order.iter_mut().map(|(key, _)| key);
        let most = self.first.iter_mut().map(|first| &mut first.most);
        let mut exprs: Vec<_> = self.by.iter_mut().chain(keys).chain(most).collect();
        for (_, made) in &mut self.made {
            match &mut made.function {
                WindowFunction::Aggregate(fold) => exprs.extend(fold.exprs()),
                function => exprs.extend(function.exprs_mut()),
            }
        }
        exprs
    }

    /// The folds among what it makes.
    pub(super) fn folds(&mut self) -> impl Iterator<Item = &mut Fold> {
        self.made.iter_mut().filter_map(|(_, made)| {
            if let WindowFunction::Aggregate(fold) = &mut made.function {
                Some(fold)
            } else {
                None
            }
        })
    }

    /// What it computes of a row, but for the folds.
    pub(super) fn values(&mut self) -> Vec<&mut Expr> {
        let keys = self.order.iter_mut().map(|(key, _)| key);
        let made = self.made.iter_mut();
        let made = made.flat_map(|(_, made)| made.function.exprs_mut());
        self.by.iter_mut().chain(keys).chain(made).collect()
    }

    /// The places that it fills.
    pub(super) fn places(&self) -> impl Iterator<Item = Slot> {
        self.made.iter().map(|(slot, _)| *slot)
    }
}
