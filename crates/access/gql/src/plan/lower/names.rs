//! The variables in sight at one point of a query.

use std::sync::Arc;

use leaph_gql_planner::plan::is_made_up;

use super::{Refused, times_read};
use crate::plan::expr::Fold;
use crate::plan::{Landing, Score, Slot, Step};

/// The variables in sight, in the order they were bound, and the folds of
/// the groups that the rows stand for, if they stand for any.
///
/// It gives out the places of the rows one after another, and again once
/// the rows that held something there are gone.
#[derive(Debug, Clone)]
pub(super) struct Scope {
    names: Vec<(Arc<str>, Slot)>,
    folds: Option<Folds>,
    scores: Scores,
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
            scores: Scores::default(),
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

/// The scores that the rows have.
#[derive(Debug, Clone, Default)]
struct Scores {
    /// Those that a step gives them already.
    known: Vec<Score>,
    /// Those that none does yet.
    owed: Vec<Score>,
    /// Those that none does yet of the rows that these are made of.
    before: Vec<Score>,
    /// Those that none does yet of the rows of a group, which something is made
    /// of.
    folded: Vec<Score>,
    /// Those that the rows of the groups have.
    grouped: Vec<Score>,
}

impl Scores {
    /// Those of rows that are made of the ones that have these.
    fn renewed(&self) -> Self {
        let owed = self.before.iter().chain(&self.owed);
        Self {
            before: owed.cloned().collect(),
            folded: self.folded.clone(),
            ..Self::default()
        }
    }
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
    pub(super) fn renewed(&self) -> Self {
        Self {
            names: Vec::new(),
            folds: None,
            scores: self.scores.renewed(),
            next: self.floor,
            floor: self.floor,
        }
    }

    /// Whether `slot` is the place of a name.
    pub(super) fn is_named(&self, slot: Slot) -> bool {
        self.names.iter().any(|(_, named)| *named == slot)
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
        self.scores.grouped = self.scores.known.clone();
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

    /// The place that the rows have `score` in, which a step is to
    /// [give](Self::pay) them.
    pub(super) fn scored(&mut self, score: impl Fn(Slot) -> Score) -> Slot {
        let all = self.scores.known.iter().chain(&self.scores.owed);
        let mut slots = all.map(|known| (known.slot, *known == score(known.slot)));
        if let Some((slot, _)) = slots.find(|(_, is_same)| *is_same) {
            return slot;
        }
        let slot = self.fresh();
        self.scores.owed.push(score(slot));
        slot
    }

    /// Has a step give the rows each score that they are owed, before the first
    /// of `steps` from the one at `from` on that reads it, or before the
    /// groups are made that it is folded in.
    ///
    /// # Errors
    ///
    /// [`Refused`] when a change reads it.
    pub(super) fn pay(&mut self, from: usize, steps: &mut Vec<Step>) -> Result<(), Refused> {
        // One that is made of another is given after it.
        for score in std::mem::take(&mut self.scores.owed).into_iter().rev() {
            // What is made of a group is not there for the rows after it.
            if self.give(&score, from, steps)?.is_some() {
                self.scores.known.push(score);
            }
        }
        let before = std::mem::take(&mut self.scores.before);
        let folded = std::mem::take(&mut self.scores.folded);
        for score in before.iter().chain(&folded).rev() {
            let _reader = self.give(score, from, steps)?;
        }
        Ok(())
    }

    /// Has a step give the rows `score`, as [`pay`](Self::pay) says: where the
    /// one is that reads it, unless groups are made of it.
    fn give(
        &mut self,
        score: &Score,
        from: usize,
        steps: &mut Vec<Step>,
    ) -> Result<Option<usize>, Refused> {
        let reads = |step: &mut Step| {
            let mut exprs = step.exprs().into_iter();
            exprs.any(|expr| times_read(score.slot, expr) > 0)
        };
        let own = steps.iter_mut().skip(from).position(reads);
        let own = own.map(|at| from.saturating_add(at));
        // What is made of the groups may be written in the step already, or is
        // to be: then that is where they are made.
        let at = own.or_else(|| steps.iter_mut().rposition(reads));
        let at = at.or_else(|| self.folds.as_ref().map(|folds| folds.at));
        let at = at.ok_or_else(|| Refused::unsupported("a score within a change"))?;
        if let Some(folds) = &mut self.folds
            && folds.at >= at
        {
            folds.at = folds.at.saturating_add(1);
        }
        steps.insert(at, Step::Score(Box::new(score.clone())));
        Ok(own)
    }

    /// Nothing, unless the rows are owed a score, which `what` cannot have read.
    pub(super) fn owes_none(&self, what: &str) -> Result<(), Refused> {
        if self.scores.owed.is_empty() {
            Ok(())
        } else {
            Err(Refused::unsupported(format!("a score within {what}")))
        }
    }

    /// What is in sight for something that is made of the rows of a group, which
    /// stands for no group itself. It is to be [left](Self::leave).
    pub(super) fn folding(&mut self) -> Self {
        let has = match self.folds {
            Some(_) => &self.scores.grouped,
            None => &self.scores.known,
        };
        let scores = Scores {
            known: has.clone(),
            owed: std::mem::take(&mut self.scores.folded),
            ..Scores::default()
        };
        Self {
            scores,
            ..self.within()
        }
    }

    /// Is owed the scores that `folding`, which this [gave](Self::folding), is.
    pub(super) fn leave(&mut self, folding: Self) {
        self.scores.folded = folding.scores.owed;
        self.next = folding.next;
    }

    /// What is in sight for something within that is worked out apart from
    /// the groups here: the same variables, and no folds.
    pub(super) fn within(&self) -> Self {
        Self {
            names: self.names.clone(),
            folds: None,
            scores: Scores::default(),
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

    /// Leaves the places be that `within`, a scope within this one, gave out.
    pub(super) const fn pass(&mut self, within: &Self) {
        self.next = within.next;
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
