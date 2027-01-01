//! What steps that look at many rows want of each, worked out before them.
//!
//! A fold, a sort or a set wants a few values of each row, and none of the
//! rest that the row found on its way. Rows of just these values are made
//! by a [`Step::Project`] that each row goes through by itself, so it is
//! done wherever the row is, and little is carried from there.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::expr::{Expr, Fold, reads};
use super::{Around, Beside, Landing, Repeats, Slot, Step};

/// `steps`, after which `columns` are read, with what those that look at
/// many rows want worked out before them, and what is read of several
/// vertices of a row read of one after another.
///
/// So it is with the steps of a query within, after which what it fills is
/// read.
pub(crate) fn early(mut steps: Vec<Step>, columns: &[Slot]) -> Vec<Step> {
    let mut taken = BTreeSet::new();
    for step in &mut steps {
        mentions(step, &mut taken);
    }
    let mut lifted = Lifted {
        next: taken.last().map_or(Slot::FIRST, |last| last.next()),
        values: Vec::new(),
    };
    lifted.all(steps, columns, &BTreeSet::new())
}

/// Values worked out early, each in a place of its own.
struct Lifted {
    next: Slot,
    values: Vec<(Slot, Expr)>,
}

impl Lifted {
    /// `steps`, after which `columns` are read, of rows that have vertices in
    /// `began`.
    fn all(&mut self, steps: Vec<Step>, columns: &[Slot], began: &BTreeSet<Slot>) -> Vec<Step> {
        let steps = self.before(steps, columns, began);
        self.one_by_one(steps, began)
    }

    /// [`Self::all`] of the steps of a query within, which has nothing worked
    /// out by then.
    fn within(&mut self, steps: &mut Vec<Step>, columns: &[Slot], began: &BTreeSet<Slot>) {
        let mut inner = Self {
            next: self.next,
            values: Vec::new(),
        };
        *steps = inner.all(std::mem::take(steps), columns, began);
        self.next = inner.next;
    }

    /// `steps`, after which `columns` are read, those that look at many rows
    /// after a [`Step::Project`] of what they want, of rows that have vertices
    /// in `began`.
    fn before(&mut self, steps: Vec<Step>, columns: &[Slot], began: &BTreeSet<Slot>) -> Vec<Step> {
        let mut ahead = VecDeque::from(steps);
        let mut out: Vec<Step> = Vec::with_capacity(ahead.len());
        while let Some(mut step) = ahead.pop_front() {
            if let Step::Beside(beside) = &mut step {
                self.sides(&mut out, beside, &mut ahead);
            }
            if !out.last().is_some_and(Step::is_by_row) {
                out.push(step);
                continue;
            }
            if let Step::Project(values, repeats @ Repeats::Dropped) = &mut step {
                let alike = values.iter().map(|(slot, _)| (*slot, Expr::Bound(*slot)));
                let alike = alike.collect();
                *repeats = Repeats::Kept;
                out.push(step);
                step = Step::Project(alike, Repeats::Dropped);
            } else if let Step::Fold { by, folds, .. } = &mut step {
                self.lift_all(by);
                self.lift_folds(folds.iter_mut().map(|(_, fold)| fold));
                out.push(self.project(&mut step, &mut ahead, columns));
            } else if let Step::Window(window) = &mut step {
                self.lift_all(window.values());
                self.lift_folds(window.folds());
                // No row goes, so that what is read of it later is read where
                // it is now.
                let filled = out.iter().flat_map(Step::places);
                let there = began.iter().copied().chain(filled).collect();
                self.lift_later(&mut ahead, &there);
                out.push(self.project(&mut step, &mut ahead, columns));
            } else if let Step::Draw(_, drawing) = &mut step {
                self.lift_all(drawing.exprs());
                let filled = out.iter().flat_map(Step::places);
                let there = began.iter().copied().chain(filled).collect();
                self.lift_later(&mut ahead, &there);
                out.push(self.project(&mut step, &mut ahead, columns));
            } else if let Step::Sort(keys) = &mut step {
                self.lift_all(keys.iter_mut().map(|(key, _)| key));
                out.push(self.project(&mut step, &mut ahead, columns));
            }
            out.push(step);
        }
        out
    }

    /// Has `out`, the steps before `beside`, and those within it read what the steps
    /// `ahead` want of each vertex that is read there anyway for the two to be
    /// joined.
    fn sides(&mut self, out: &mut Vec<Step>, beside: &mut Beside, ahead: &mut VecDeque<Step>) {
        let is_key = |step: &&mut Step| {
            let here = |slot: &Slot| beside.on.iter().any(|[here, _]| here == slot);
            matches!(step, Step::Let(slot, _) if here(slot))
        };
        let mut read = BTreeSet::new();
        for expr in out.iter_mut().filter(is_key).flat_map(Step::exprs) {
            reads(expr, &mut read);
        }
        out.extend(self.later(ahead, &read));
        if !beside.then.is_empty() {
            return;
        }
        let mut found = BTreeSet::new();
        for expr in beside.steps.iter_mut().flat_map(Step::exprs) {
            reads(expr, &mut found);
        }
        found.retain(|slot| beside.fills.contains(slot));
        let later = self.later(ahead, &found);
        beside.fills.extend(later.iter().flat_map(Step::places));
        beside.steps.extend(later);
    }

    /// The steps that read each property of what `there` is that those `ahead`
    /// want, which have it from there then.
    fn later(&mut self, ahead: &mut VecDeque<Step>, there: &BTreeSet<Slot>) -> Vec<Step> {
        let known = std::mem::take(&mut self.values);
        self.lift_later(ahead, there);
        let later = std::mem::replace(&mut self.values, known).into_iter();
        later.map(|(slot, value)| Step::Let(slot, value)).collect()
    }

    /// `steps`, each of which reads the properties of one vertex of a row
    /// at most where the row is on its way: two may be far apart, and no
    /// one place has both.
    fn one_by_one(&mut self, steps: Vec<Step>, began: &BTreeSet<Slot>) -> Vec<Step> {
        let mut vertices = began.clone();
        let mut out = Vec::with_capacity(steps.len());
        let mut is_sorted = false;
        for mut step in steps.into_iter().flat_map(conditions_apart) {
            for expr in step.exprs() {
                self.reuse(expr);
            }
            is_sorted = step.sorts() || (is_sorted && step.keeps_order());
            if step.is_by_row() && !is_sorted {
                out.extend(self.apart(&mut step, &vertices));
            }
            if let Step::Each {
                steps: inner,
                fills,
                ..
            } = &mut step
            {
                self.within(inner, fills, &vertices);
            } else if let Step::Beside(beside) = &mut step {
                self.found(beside, &vertices);
            } else if let Step::Combine { with, columns, .. } = &mut step {
                let there: Vec<_> = columns.iter().map(|(_, there)| *there).collect();
                self.within(with, &there, began);
            }
            if let Step::Project(columns, _) = &step {
                self.values.clear();
                vertices = columns
                    .iter()
                    .filter(|(_, value)| is_one_of(value, &vertices))
                    .map(|(slot, _)| *slot)
                    .collect();
            } else if matches!(step, Step::Fold { .. } | Step::Combine { .. }) {
                // The rows are others, or have others beside them.
                self.values.clear();
            } else {
                found(&mut step, &mut vertices);
            }
            out.push(step);
        }
        out
    }

    /// [`Self::within`] of the steps of `beside`, for rows that have vertices in
    /// `vertices`.
    fn found(&mut self, beside: &mut Beside, vertices: &BTreeSet<Slot>) {
        let nothing = BTreeSet::new();
        let began = match beside.around {
            Around::Nothing => &nothing,
            Around::Marked(_) => vertices,
        };
        let keys: Vec<_> = beside.on.iter().map(|[_, there]| *there).collect();
        if beside.then.is_empty() {
            let wanted: Vec<_> = beside.fills.iter().copied().chain(keys).collect();
            self.within(&mut beside.steps, &wanted, began);
            return;
        }
        // What the steps for the rows of one key want is worked out before that, for
        // all at once.
        let mut steps = std::mem::take(&mut beside.steps);
        steps.append(&mut beside.then);
        self.within(&mut steps, &beside.fills, began);
        let is_key = |step: &Step| matches!(step, Step::Let(slot, _) if keys.contains(slot));
        let mut after = steps
            .iter()
            .enumerate()
            .skip(steps.iter().rposition(is_key).unwrap_or(0));
        let apart = after.find(|(_, step)| !step.is_by_row() && !matches!(step, Step::Beside(_)));
        let apart = apart.map_or(steps.len(), |(at, _)| at);
        beside.then = steps.split_off(apart);
        beside.steps = steps;
        if let Some(Step::Project(columns, _)) = beside.steps.last_mut() {
            let mut kept: BTreeMap<_, _> = std::mem::take(columns).into_iter().collect();
            for key in keys {
                let _value = kept.entry(key).or_insert(Expr::Bound(key));
            }
            columns.extend(kept);
        }
    }

    /// The steps that read each property which `step` wants of `vertices`,
    /// if it wants some of more than one, and has it read them no more.
    fn apart(&mut self, step: &mut Step, vertices: &BTreeSet<Slot>) -> Vec<Step> {
        let mut read: Vec<(Slot, Expr)> = Vec::new();
        for expr in step.exprs() {
            properties(expr, vertices, &mut read);
        }
        read.sort_by_key(|(vertex, _)| *vertex);
        let of: BTreeSet<_> = read.iter().map(|(vertex, _)| vertex).collect();
        if of.len() < 2 {
            return Vec::new();
        }
        let known = self.values.len();
        for (_, property) in &mut read {
            self.lift(property);
        }
        for expr in step.exprs() {
            self.reuse(expr);
        }
        let fresh = self.values.iter().skip(known).cloned();
        fresh.map(|(slot, value)| Step::Let(slot, value)).collect()
    }

    /// Has `expr` read its value from where it is put early.
    fn lift(&mut self, expr: &mut Expr) {
        if matches!(expr, Expr::Constant(_) | Expr::Given(_) | Expr::Bound(_)) {
            return;
        }
        if let Some(slot) = self.find(expr) {
            *expr = Expr::Bound(slot);
            return;
        }
        let slot = self.next;
        self.next = slot.next();
        self.values
            .push((slot, std::mem::replace(expr, Expr::Bound(slot))));
    }

    /// [`Self::lift`]s each of `exprs`.
    fn lift_all<'a>(&mut self, exprs: impl IntoIterator<Item = &'a mut Expr>) {
        for expr in exprs {
            self.lift(expr);
        }
    }

    /// As [`Self::lift`], of what each of `folds` takes of a row. One that
    /// leaves rows out works nothing out of these, so it stays as it is.
    fn lift_folds<'a>(&mut self, folds: impl IntoIterator<Item = &'a mut Fold>) {
        let all = folds.into_iter().filter(|fold| fold.filter.is_none());
        for fold in all {
            self.lift_all(fold.exprs());
        }
    }

    /// [`Self::lift`]s each property of what `there` is that the steps `ahead`
    /// read of the same rows.
    fn lift_later(&mut self, ahead: &mut VecDeque<Step>, there: &BTreeSet<Slot>) {
        for expr in read_after(ahead) {
            self.lift_properties(expr, there);
        }
    }

    /// [`Self::lift`]s each property that `expr` reads of what `there` is.
    fn lift_properties(&mut self, expr: &mut Expr, there: &BTreeSet<Slot>) {
        if let Expr::Property(of, _) = expr
            && is_one_of(of, there)
        {
            self.lift(expr);
            return;
        }
        for child in expr.children() {
            self.lift_properties(child, there);
        }
    }

    /// Where the value of `expr` is put.
    fn find(&self, expr: &Expr) -> Option<Slot> {
        let same = self.values.iter().find(|(_, value)| value == expr);
        same.map(|(slot, _)| *slot)
    }

    /// Has `expr` read what is worked out early from where it is put.
    fn reuse(&self, expr: &mut Expr) {
        if let Some(slot) = self.find(expr) {
            *expr = Expr::Bound(slot);
        } else {
            for child in expr.children() {
                self.reuse(child);
            }
        }
    }

    /// The rows that `step` and those `ahead` of it want, `columns` last:
    /// the values lifted for it, and what they read besides.
    fn project(&mut self, step: &mut Step, ahead: &mut VecDeque<Step>, columns: &[Slot]) -> Step {
        let mut wanted = BTreeSet::new();
        wants(step, &mut wanted);
        let mut is_over = false;
        for later in ahead.iter_mut() {
            // New rows, or others beside these.
            is_over = matches!(later, Step::Project(..) | Step::Combine { .. });
            for expr in later.exprs() {
                self.reuse(expr);
            }
            wants(later, &mut wanted);
            if is_over {
                break;
            }
        }
        if !is_over {
            wanted.extend(columns);
        }
        let mut values = std::mem::take(&mut self.values);
        for (slot, _) in &values {
            let _is_wanted = wanted.remove(slot);
        }
        values.extend(wanted.into_iter().map(|slot| (slot, Expr::Bound(slot))));
        Step::Project(values, Repeats::Kept)
    }
}

/// What the steps `ahead` compute of rows that are there before them, up to the
/// first that may make others of them.
fn read_after(ahead: &mut VecDeque<Step>) -> Vec<&mut Expr> {
    let mut exprs = Vec::new();
    for step in ahead {
        let is_last = matches!(step, Step::Project(..) | Step::Fold { .. });
        let is_of_these = is_last
            || step.sorts()
            || matches!(
                step,
                Step::Filter(_) | Step::Let(..) | Step::Draw(..) | Step::Beside(_)
            );
        if is_of_these {
            exprs.extend(step.exprs());
        }
        if is_last || !is_of_these {
            break;
        }
    }
    exprs
}

/// `step`, in a step for each condition if it has several: a row may go
/// elsewhere for the next, or need not.
fn conditions_apart(step: Step) -> Vec<Step> {
    if let Step::Filter(conditions) = step {
        let alone = conditions.into_iter();
        alone
            .map(|condition| Step::Filter(vec![condition]))
            .collect()
    } else {
        vec![step]
    }
}

/// Adds the places where `step` puts vertices to `vertices`.
fn found(step: &mut Step, vertices: &mut BTreeSet<Slot>) {
    if let Step::Scan(slot, _) | Step::Seek(slot, _) | Step::Lookup(slot, ..) = step {
        vertices.extend([*slot]);
    } else if let Step::Worded(worded) = step {
        vertices.extend([worded.vertex]);
    } else if let Step::Nearest(nearest) = step {
        vertices.extend([nearest.found()]);
    } else if let Step::Closest(closest) = step {
        vertices.extend([closest.vertex]);
    } else if let Step::Hop(hop) | Step::Near(hop, _) = step {
        vertices.extend(hop.to.filled());
    } else if let Step::Along(hop, _) = step {
        vertices.extend(hop.to.filled().into_iter().chain([hop.from]));
    } else if let Step::Search(search) = step {
        let ends = search.parts().iter().map(|part| part.hop.to);
        vertices.extend(ends.filter_map(Landing::filled));
    }
    for within in step.within().into_iter().flatten() {
        found(within, vertices);
    }
}

/// Whether `expr` is what one of `places` holds.
fn is_one_of(expr: &Expr, places: &BTreeSet<Slot>) -> bool {
    matches!(expr, Expr::Bound(slot) if places.contains(slot))
}

/// Adds the properties that `expr` reads of `vertices` to `read`.
fn properties(expr: &mut Expr, vertices: &BTreeSet<Slot>, read: &mut Vec<(Slot, Expr)>) {
    if let Expr::Property(of, _) = expr
        && let Expr::Bound(vertex) = **of
        && vertices.contains(&vertex)
    {
        read.push((vertex, expr.clone()));
    }
    for child in expr.children() {
        properties(child, vertices, read);
    }
}

/// Adds each place that `step` reads of the rows before it to `places`. It
/// may add some that it fills, but none of the rows that it makes anew.
fn wants(step: &mut Step, places: &mut BTreeSet<Slot>) {
    if matches!(step, Step::Fold { .. } | Step::Project(..)) {
        for expr in step.exprs() {
            reads(expr, places);
        }
    } else {
        mentions(step, places);
    }
}

/// Adds each place that `step` reads or fills to `places`.
pub(super) fn mentions(step: &mut Step, places: &mut BTreeSet<Slot>) {
    places.extend(step.places());
    for expr in step.exprs() {
        reads(expr, places);
    }
    for within in step.within().into_iter().flatten() {
        mentions(within, places);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use leaph_gql::ast::{AggregateFunc, Keyword, ValueType, WindowFrame, WindowFunction};
    use leaph_sql::schema::Steps;
    use oleaph_data::PropertyId;

    use super::{early, mentions};
    use crate::catalog::source::Source;
    use crate::catalog::table::sequence::Separate;
    use crate::plan::change::Drawing;
    use crate::plan::expr::{Expr, Fold, Order, Property};
    use crate::plan::window::{Made, Window};
    use crate::plan::{Around, Beside, Listed, Misfit, Repeats, Slot, Step, Unmatched};

    /// `of`, put where they are.
    fn as_is(of: &[Slot]) -> Step {
        let columns = of.iter().map(|slot| (*slot, Expr::Bound(*slot)));
        Step::Project(columns.collect(), Repeats::Kept)
    }

    /// The first three places.
    fn slots() -> [Slot; 3] {
        let first = Slot::FIRST;
        [first, first.next(), first.next().next()]
    }

    fn read(of: Slot) -> Expr {
        let property = Property {
            name: "x".into(),
            number: Some(PropertyId::new(1)),
        };
        Expr::Property(Box::new(Expr::Bound(of)), property)
    }

    fn scans() -> Vec<Step> {
        let scan = |slot| Step::Scan(slot, Listed::Every);
        slots().map(scan).to_vec()
    }

    /// What kind each of the steps that `steps` become is of, past scans.
    fn kinds(steps: Vec<Step>) -> String {
        let steps = early(steps, &[]);
        let past = steps
            .iter()
            .skip_while(|step| matches!(step, Step::Scan(..)));
        let kinds = past.map(|step| {
            let shown = format!("{step:?}");
            shown.split(['(', ' ']).next().unwrap().to_owned()
        });
        kinds.collect::<Vec<_>>().join(" ")
    }

    fn after_scans(steps: impl IntoIterator<Item = Step>) -> String {
        kinds(scans().into_iter().chain(steps).collect())
    }

    fn all(of: &[Slot]) -> Expr {
        Expr::Coalesce(of.iter().copied().map(read).collect())
    }

    #[test]
    fn properties_of_several_vertices_are_read_one_after_another() {
        let [a, b, c] = slots();
        let filter = |of: &[Slot]| Step::Filter(vec![all(of)]);
        assert_eq!(after_scans([filter(&[a])]), "Filter");
        assert_eq!(after_scans([filter(&[a, a])]), "Filter");
        assert_eq!(after_scans([filter(&[a, b])]), "Let Let Filter");
        assert_eq!(after_scans([filter(&[a, b, c])]), "Let Let Let Filter");
        // They are known by then.
        assert_eq!(
            after_scans([filter(&[a, b]), filter(&[b, a])]),
            "Let Let Filter Filter"
        );
    }

    #[test]
    fn what_many_rows_want_is_worked_out_once() {
        let [a, b, _] = slots();
        let sort = || Step::Sort(vec![(read(a), Order::default())]);
        assert_eq!(after_scans([sort()]), "Project Sort");
        assert_eq!(after_scans([sort(), sort()]), "Project Sort Sort");
        let kept = Step::Project(vec![(b, Expr::Bound(a))], Repeats::Kept);
        assert_eq!(after_scans([kept, sort()]), "Project Project Sort");
        let distinct = Step::Project(vec![(b, read(a))], Repeats::Dropped);
        assert_eq!(after_scans([distinct]), "Project Project");
    }

    /// Rows numbered in the order of what is read of the first place, the
    /// number put in `to`.
    fn numbered(to: Slot) -> Step {
        in_order(WindowFunction::RowNumber, to)
    }

    /// What `function` makes of rows in the order of what is read of the first
    /// place, put in `to`.
    fn in_order(function: WindowFunction<Expr, Fold>, to: Slot) -> Step {
        let made = Made {
            function,
            frame: WindowFrame::standard(),
        };
        Step::Window(Box::new(Window {
            by: Vec::new(),
            order: vec![(read(Slot::FIRST), Order::default())],
            first: None,
            made: vec![(to, made)],
        }))
    }

    #[test]
    fn what_is_read_past_a_window_is_worked_out_before_it() {
        let [a, b, c] = slots();
        let number = c.next();
        let reading = |steps: Vec<Step>| {
            let steps = early(scans().into_iter().chain(steps).collect(), &[]);
            let past = steps
                .into_iter()
                .skip_while(|step| !matches!(step, Step::Window(_)));
            let exprs = past.flat_map(|mut step| {
                let shown = step.exprs().into_iter().map(|expr| format!("{expr:?}"));
                shown.collect::<Vec<_>>()
            });
            exprs.filter(|expr| expr.contains("Property")).count()
        };
        let both = |of: Slot| Step::Project(vec![(a, all(&[b, of]))], Repeats::Kept);
        assert_eq!(
            after_scans([numbered(number), both(c)]),
            "Let Let Let Project Window Project"
        );
        assert_eq!(reading(vec![numbered(number), both(c)]), 0);
        // Past a condition, an order and another window as well.
        let filter = || Step::Filter(vec![read(b)]);
        let sort = || Step::Sort(vec![(read(c), Order::default())]);
        let another = numbered(number.next());
        let steps = vec![numbered(number), another, filter(), sort(), both(c)];
        assert_eq!(reading(steps), 0);
        // What the window makes is not there before it.
        assert_eq!(reading(vec![numbered(number), both(number)]), 1);
        // Neither is what others find after it, nor are the rows the same then.
        let scan = Step::Scan(number.next(), Listed::Every);
        assert_eq!(reading(vec![numbered(number), scan, filter()]), 1);
        let anew = Step::Project(
            vec![(a, Expr::Bound(b)), (b, Expr::Bound(a))],
            Repeats::Kept,
        );
        assert_eq!(reading(vec![numbered(number), anew, filter()]), 1);
        // What it sums is read before it, unless only some rows count.
        let summed = |counts: Option<Expr>| {
            let fold = Fold {
                function: AggregateFunc::Sum,
                value: Some(read(b)),
                fraction: None,
                repeats: Repeats::Kept,
                filter: counts,
                order: Vec::new(),
            };
            in_order(WindowFunction::Aggregate(fold), number)
        };
        assert_eq!(reading(vec![summed(None)]), 0);
        assert_eq!(reading(vec![summed(Some(Expr::Bound(c)))]), 1);
    }

    #[test]
    fn what_is_read_past_a_draw_is_worked_out_before_it() {
        let [a, b, c] = slots();
        let draw = Step::Draw(c.next(), Drawing::Fraction);
        let both = Step::Project(vec![(a, all(&[b, c]))], Repeats::Kept);
        assert_eq!(
            after_scans([draw.clone(), both.clone()]),
            "Let Let Project Draw Project"
        );
        // Between it and what reads as well.
        let sorted = Step::Sort(vec![(read(a), Order::default())]);
        assert_eq!(
            after_scans([numbered(c.next().next()), draw, sorted, both]),
            "Let Let Let Project Window Draw Sort Project"
        );
        // So is what a sequence is set to.
        let kind = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let kept = Source::new(&kind).unwrap();
        let sequence = Separate::new(kept, Steps::of(&kind), None).sequence();
        let to = Box::new([all(&[a, b]), read(c)]);
        let set = Step::Draw(c.next(), Drawing::Set(sequence, to));
        assert_eq!(after_scans([set]), "Let Let Let Project Draw");
    }

    #[test]
    fn a_window_mentions_what_it_reads_and_what_it_makes() {
        let [a, _, c] = slots();
        let mut places = BTreeSet::new();
        mentions(&mut numbered(c), &mut places);
        assert_eq!(places, BTreeSet::from([a, c]));
    }

    #[test]
    fn rows_in_order_stay_so() {
        let [a, b, c] = slots();
        let sort = || Step::Sort(vec![(read(a), Order::default())]);
        let both = || Step::Project(vec![(a, all(&[b, c]))], Repeats::Kept);
        assert_eq!(after_scans([both()]), "Let Let Project");
        assert_eq!(after_scans([sort(), both()]), "Project Sort Project");
        let filter = Step::Filter(vec![all(&[b, c])]);
        assert_eq!(after_scans([sort(), filter]), "Project Sort Let Let Filter");
    }

    #[test]
    fn a_vertex_is_one_under_another_name_too() {
        let [a, b, c] = slots();
        let filter = || Step::Filter(vec![all(&[a, b])]);
        assert_eq!(
            after_scans([as_is(&[a, b]), filter()]),
            "Project Let Let Filter"
        );
        // `b` is no vertex now.
        let one = Step::Project(vec![(a, Expr::Bound(a)), (b, read(c))], Repeats::Kept);
        assert_eq!(after_scans([one, filter()]), "Project Filter");
    }

    #[test]
    fn columns_last_as_long_as_the_rows_that_have_them() {
        let [a, b, _] = slots();
        let kept = |after: Vec<Step>| {
            let sort = Step::Sort(vec![(read(a), Order::default())]);
            let steps = scans().into_iter().chain([sort]).chain(after).collect();
            let steps = early(steps, &[b]);
            let mut projects = steps.into_iter().filter_map(|step| {
                let is_project = matches!(step, Step::Project(..));
                is_project.then(|| step.places().contains(&b))
            });
            projects.next()
        };
        assert_eq!(kept(Vec::new()), Some(true));
        let anew = Step::Project(vec![(a, read(a))], Repeats::Kept);
        assert_eq!(kept(vec![anew]), Some(false));
    }

    /// What `steps` become, those of the [`Step::Beside`] among them, and those that
    /// come then: what kind each is of, and how many properties it reads.
    fn reading(steps: Vec<Step>) -> [Vec<String>; 3] {
        let [mut around, mut within, mut then] = [const { Vec::new() }; 3];
        for mut step in early(steps, &[]) {
            if let Step::Beside(beside) = &mut step {
                around.push("Beside".into());
                within.extend(beside.steps.iter_mut().map(read_by));
                then.extend(beside.then.iter_mut().map(read_by));
            } else {
                around.push(read_by(&mut step));
            }
        }
        [around, within, then]
    }

    /// The kind of `step`, and how many properties it reads.
    fn read_by(step: &mut Step) -> String {
        let shown = format!("{step:?}");
        let exprs = step.exprs().into_iter().map(|expr| format!("{expr:?}"));
        let count: usize = exprs.map(|expr| expr.matches("PropertyId").count()).sum();
        let kind = shown.split(['(', ' ']).next().unwrap();
        format!("{kind} {count}")
    }

    /// The second place, joined to the first by what is read of both.
    fn joined(then: Vec<Step>) -> Vec<Step> {
        let [a, b, c] = slots();
        let [here, there] = [c, c.next()];
        let beside = Beside {
            around: Around::Nothing,
            steps: vec![Step::Scan(b, Listed::Every), Step::Let(there, read(b))],
            fills: vec![b],
            on: vec![[here, there]],
            misfit: Misfit::Refused,
            then,
            unmatched: Unmatched::Dropped,
        };
        vec![
            Step::Scan(a, Listed::Every),
            Step::Let(here, read(a)),
            Step::Beside(Box::new(beside)),
        ]
    }

    fn other(of: Slot) -> Expr {
        let property = Property {
            name: "y".into(),
            number: Some(PropertyId::new(2)),
        };
        Expr::Property(Box::new(Expr::Bound(of)), property)
    }

    #[test]
    fn what_is_wanted_of_both_sides_is_read_where_they_are_found() {
        let [a, b, _] = slots();
        let both = Step::Project(vec![(a, other(a)), (b, other(b))], Repeats::Kept);
        let mut steps = joined(Vec::new());
        steps.push(both.clone());
        assert_eq!(
            reading(steps),
            [
                vec!["Scan 0", "Let 1", "Let 1", "Beside", "Project 0"],
                vec!["Scan 0", "Let 1", "Let 1"],
                Vec::new(),
            ]
        );
        // Which of them go on is for the order to say, for which all are read before.
        let mut sorted = joined(vec![Step::Sort(vec![(other(b), Order::default())])]);
        sorted.push(both);
        assert_eq!(
            reading(sorted),
            [
                vec!["Scan 0", "Let 1", "Let 1", "Beside", "Project 1"],
                vec!["Scan 0", "Let 1", "Project 1"],
                vec!["Sort 0"],
            ]
        );
    }
}
