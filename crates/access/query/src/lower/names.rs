//! The variables in sight at one point of a query.

use std::sync::Arc;

use crate::plan::expr::Fold;
use crate::plan::{Slot, Step};

/// Whether the planner made `name` up, for what the query gives none.
pub(super) fn is_hidden(name: &str) -> bool {
    name.starts_with("__")
}

/// The variables in sight, in the order they were bound, and the folds of
/// the groups that the rows stand for, if they stand for any.
#[derive(Debug, Clone, Default)]
pub(super) struct Scope {
    names: Vec<(Arc<str>, Slot)>,
    folds: Option<Folds>,
}

/// What is made of each group by the step `at`, so far as anything asks.
#[derive(Debug, Clone)]
pub(super) struct Folds {
    at: usize,
    known: Vec<(Slot, Fold)>,
}

impl Scope {
    /// The place of `name`.
    pub(super) fn slot(&self, name: &str) -> Option<Slot> {
        let named = |(known, slot): &(Arc<str>, Slot)| (&**known == name).then_some(*slot);
        self.names.iter().find_map(named)
    }

    /// Puts `name` in `slot`, in place of what it was.
    pub(super) fn bind(&mut self, name: &str, slot: Slot) {
        self.names.retain(|(known, _)| &**known != name);
        self.names.push((Arc::from(name), slot));
    }

    /// Puts `name` in `slot`, a column of a result, beside any other of the
    /// same name: a query need not name its columns apart.
    pub(super) fn show(&mut self, name: &str, slot: Slot) {
        self.names.push((Arc::from(name), slot));
    }

    /// Leaves only `names` in sight.
    pub(super) fn keep(&mut self, names: &[Arc<str>]) {
        self.names.retain(|(known, _)| names.contains(known));
    }

    /// The names a query gave, and their places.
    pub(super) fn visible(&self) -> Vec<(String, Slot)> {
        let given = self.names.iter().filter(|(name, _)| !is_hidden(name));
        given
            .map(|(name, slot)| (name.to_string(), *slot))
            .collect()
    }

    /// Adds what `other` binds that `outer`, where it began, does not, but
    /// for names that are here already. The places these are in.
    pub(super) fn join(&mut self, other: &Self, outer: &Self) -> Vec<Slot> {
        let mut added = Vec::new();
        for (name, slot) in &other.names {
            let is_outer = outer.slot(name) == Some(*slot);
            if !is_outer && (self.slot(name).is_none() || is_hidden(name)) {
                self.bind(name, *slot);
                added.push(*slot);
            }
        }
        added
    }

    /// The rows stand for groups from the step `at` on, which makes `known`
    /// of each.
    pub(super) fn fold(&mut self, at: usize, known: Vec<(Slot, Fold)>) {
        self.folds = Some(Folds { at, known });
    }

    /// The place of `fold` of the groups, which is `fresh` if nothing asked
    /// for it before; `None` when the rows stand for no groups.
    pub(super) fn folded(&mut self, fold: Fold, fresh: Slot) -> Option<Slot> {
        let folds = self.folds.as_mut()?;
        if let Some((slot, _)) = folds.known.iter().find(|(_, known)| *known == fold) {
            return Some(*slot);
        }
        folds.known.push((fresh, fold));
        Some(fresh)
    }

    /// What is in sight for something within that is worked out apart from
    /// the groups here: the same variables, and no folds.
    pub(super) fn within(&self) -> Self {
        Self {
            names: self.names.clone(),
            folds: None,
        }
    }

    /// Sees the variables that `within`, a scope within this one, came to.
    pub(super) fn adopt(&mut self, within: Self) {
        self.names = within.names;
    }

    /// Writes what is made of the groups into the step of `steps` that
    /// makes it: nothing after asks for more.
    pub(super) fn close(&mut self, steps: &mut [Step]) {
        let Some(asked) = self.folds.take() else {
            return;
        };
        if let Some(Step::Fold { folds, .. }) = steps.get_mut(asked.at) {
            *folds = asked.known;
        }
    }
}
