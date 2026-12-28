//! The variables in sight at one point of a query.

use std::sync::Arc;

use leaph_gql_planner::plan::is_made_up;

use super::Refused;
use crate::plan::expr::Fold;
use crate::plan::{Landing, Slot, Step};

/// The variables in sight, in the order they were bound, and the folds of
/// the groups that the rows stand for, if they stand for any.
///
/// It gives out the places of the rows one after another, and again once
/// the rows that held something there are gone.
#[derive(Debug, Clone)]
pub(super) struct Scope {
    names: Vec<(Arc<str>, Slot)>,
    folds: Option<Folds>,
    /// The first place that is free.
    next: Slot,
    /// The first that was when the query began.
    floor: Slot,
}

impl Default for Scope {
    /// Nothing in sight, and every place free.
    fn default() -> Self {
        Self {
            names: Vec::new(),
            folds: None,
            next: Slot::FIRST,
            floor: Slot::FIRST,
        }
    }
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

    /// A place that nothing in the rows has.
    pub(super) const fn fresh(&mut self) -> Slot {
        let slot = self.next;
        self.next = slot.next();
        slot
    }

    /// The first place that is free.
    pub(super) const fn free(&self) -> Slot {
        self.next
    }

    /// A place for `name`, in place of what it was.
    pub(super) fn bind(&mut self, name: &str) -> Slot {
        self.names.retain(|(known, _)| &**known != name);
        self.show(name)
    }

    /// What finding a value for `name` does. A name that the planner made
    /// up is always a new variable: it makes up the same one again for
    /// another pattern.
    pub(super) fn land(&mut self, name: &str) -> Landing {
        match self.slot(name) {
            Some(slot) if !is_made_up(name) => Landing::Meet(slot),
            Some(_) | None => Landing::Fill(self.bind(name)),
        }
    }

    /// A place for `name`, a column of a result, beside any other of the
    /// same name: a query need not name its columns apart.
    pub(super) fn show(&mut self, name: &str) -> Slot {
        let slot = self.fresh();
        self.names.push((Arc::from(name), slot));
        slot
    }

    /// The scope of new rows, which keep nothing of those here: every place
    /// given out since the query began is free again. The rows of a long
    /// query are then only as wide as its widest part.
    pub(super) const fn renewed(&self) -> Self {
        Self {
            names: Vec::new(),
            folds: None,
            next: self.floor,
            floor: self.floor,
        }
    }

    /// Leaves only `names` in sight.
    pub(super) fn keep(&mut self, names: &[Arc<str>]) {
        self.names.retain(|(known, _)| names.contains(known));
    }

    /// The names a query gave, and their places.
    pub(super) fn visible(&self) -> Vec<(String, Slot)> {
        let given = self.names.iter().filter(|(name, _)| !is_made_up(name));
        given
            .map(|(name, slot)| (name.to_string(), *slot))
            .collect()
    }

    /// Adds what `other` binds that `outer`, where it began, does not. The
    /// places this is in.
    ///
    /// # Errors
    ///
    /// [`Refused`] when a name of the query is here already: it would stand
    /// for two things.
    pub(super) fn join(&mut self, other: &Self, outer: &Self) -> Result<Vec<Slot>, Refused> {
        let mut added = Vec::new();
        for (name, slot) in &other.names {
            if outer.slot(name) == Some(*slot) {
                continue;
            }
            if !is_made_up(name) && self.slot(name).is_some() {
                let twice = format!("a second variable {name}");
                return Err(Refused::unsupported(twice));
            }
            self.names.retain(|(known, _)| known != name);
            self.names.push((Arc::clone(name), *slot));
            added.push(*slot);
        }
        self.next = self.next.max(other.next);
        Ok(added)
    }

    /// The rows stand for groups from the step `at` on, which makes `known`
    /// of each.
    pub(super) fn fold(&mut self, at: usize, known: Vec<(Slot, Fold)>) {
        self.folds = Some(Folds { at, known });
    }

    /// The place of `fold` of the groups, a new one if nothing asked for it
    /// before; `None` when the rows stand for no groups.
    pub(super) fn folded(&mut self, fold: Fold) -> Option<Slot> {
        let known = &mut self.folds.as_mut()?.known;
        if let Some((slot, _)) = known.iter().find(|(_, known)| *known == fold) {
            return Some(*slot);
        }
        let fresh = self.next;
        self.next = fresh.next();
        known.push((fresh, fold));
        Some(fresh)
    }

    /// What is in sight for something within that is worked out apart from
    /// the groups here: the same variables, and no folds.
    pub(super) fn within(&self) -> Self {
        Self {
            names: self.names.clone(),
            folds: None,
            next: self.next,
            floor: self.floor,
        }
    }

    /// What is in sight for a query within, whose rows are put beside those
    /// here: it takes none of their places, however often its rows are
    /// [renewed](Self::renewed).
    pub(super) fn apart(&self) -> Self {
        Self {
            floor: self.next,
            ..self.within()
        }
    }

    /// The same, for rows that are put beside those of `other`.
    pub(super) fn beside(&self, other: &Self) -> Self {
        Self {
            next: other.next,
            ..self.clone()
        }
    }

    /// Sees the variables that `within`, a scope within this one, came to.
    pub(super) fn adopt(&mut self, within: Self) {
        self.names = within.names;
        self.next = within.next;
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
