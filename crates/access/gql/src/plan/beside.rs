//! Tables joined by what is equal in both, though no index tells of it.
//!
//! `FROM a JOIN b ON a.x = b.y` is planned as a look at every `b` for each
//! `a`, and then a condition, which makes as many rows as there are pairs.
//! What is found of `b` is the same for each `a`, so it is found once
//! ([`Beside`]), with the conditions that are of it alone, and each `a` goes on
//! with those that have its value. So it is with a query within that reads
//! nothing of the rows around it.
//!
//! `LEFT JOIN (SELECT …) t ON t.x = a.y` has its condition within the query, which is
//! asked anew for each `a` then. Without that, what it finds is the same for each, so
//! the condition is made one of the join ([`Free`]). Steps after it that see all of the
//! rows, such as one that counts them, sorts them or takes the first, are for those of
//! one `a`: they are carried out once for all `a` with the same value, so that
//! `(SELECT max(y) FROM t WHERE t.x = a.y)` goes by a table of `t`, too.
//!
//! Any other query within goes by the rows around it, by an index or by what is less in
//! them, and is asked for many of these at once, each with a mark to tell what was found
//! for it. The steps for those of one row alone come after that, as above.
//!
//! An index is still gone by where there is one ([`super::access::seek`]).

use std::borrow::Cow;
use std::collections::{BTreeSet, VecDeque};

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;

use super::access::ranked::first_of;
use super::early::mentions;
use super::expr::reads;
use super::expr::{Expr, Function};
use super::looking::Alike;
use super::{Around, Beside, Hop, Landing, Misfit, Reach, Repeats, Slot, Step, Unmatched};

/// `steps`, with a [`Step::Beside`] for what finds the same for each of several
/// rows. None within another may change anything, which is for the caller to see to.
pub(super) fn beside(mut steps: Vec<Step>) -> Vec<Step> {
    let mut mentioned = BTreeSet::new();
    for step in &mut steps {
        mentions(step, &mut mentioned);
    }
    let next = mentioned.last().map_or(Slot::FIRST, |last| last.next());
    Pass { next }.all(steps, &BTreeSet::new(), Began::One)
}

/// How many rows a list of steps begins with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Began {
    One,
    Many,
}

struct Pass {
    /// The first place that no row has anything in.
    next: Slot,
}

impl Pass {
    /// `steps`, of rows that have something in the places of `outer`.
    fn all(&mut self, steps: Vec<Step>, outer: &BTreeSet<Slot>, began: Began) -> Vec<Step> {
        let mut held = outer.clone();
        let mut rows = began;
        let mut out = Vec::with_capacity(steps.len());
        let mut ahead = VecDeque::from(steps);
        while let Some(mut step) = ahead.pop_front() {
            if let Step::Pair { left, right, fills } = &mut step
                && !reads_of(&right.steps, &held)
            {
                // What finds the same for each row does so for each of the pairs.
                let right = Step::Each {
                    steps: std::mem::take(&mut right.steps),
                    fills: std::mem::take(fills),
                    unmatched: Unmatched::Dropped,
                };
                let left = std::mem::take(&mut left.steps);
                ahead = left.into_iter().chain([right]).chain(ahead).collect();
                continue;
            }
            let mut free = Free::default();
            if rows == Began::Many {
                self.free(&mut step, &held, &mut free);
                self.at_once(&mut step, &held);
            }
            // Another query to combine with begins as this one did.
            let is_other = matches!(step, Step::Combine { .. });
            let mut around = Cow::Borrowed(if is_other { outer } else { &held });
            if let Step::Fixpoint(fixpoint) = &step {
                // The rows of its step have the newest ones.
                around.to_mut().extend([fixpoint.newest]);
            }
            // Those of a branch are for all rows, and others for one at a time.
            let (lists, inner) = if let Step::Beside(beside) = &mut step {
                (vec![&mut beside.steps], rows)
            } else if let Step::Optional(_) | Step::Pair { .. } | Step::Merge(..) = step {
                (step.within(), rows)
            } else {
                (step.within(), Began::One)
            };
            for list in lists {
                *list = self.all(std::mem::take(list), &around, inner);
            }
            // What comes after steps for those of one key alone is not joined by.
            let rest = if free.then.is_empty() {
                &*ahead.make_contiguous()
            } else {
                &[]
            };
            let same = (rows == Began::Many).then(|| Same::of(&step, rest, &held));
            if let Some(same) = same.flatten() {
                ahead = ahead.into_iter().skip(same.taken).collect();
                held.extend(&same.own);
                out.extend(self.joined(step, same, free));
                continue;
            }
            if let Step::Optional(_) | Step::Pair { .. } | Step::Merge(..) = &step {
                // What a branch finds is in the rows after it as well.
                mentions(&mut step, &mut held);
            } else {
                step.holds(&mut held);
            }
            if !matches!(
                step,
                Step::Filter(_) | Step::Let(..) | Step::Seek(_, Alike::This(_))
            ) {
                rows = Began::Many;
            }
            out.push(step);
        }
        out
    }

    /// Makes `step` free of the rows around it, which have something in the places of
    /// `held`, if it is a query that can be, and notes in `free` what its steps lack
    /// then.
    fn free(&mut self, step: &mut Step, held: &BTreeSet<Slot>, free: &mut Free) {
        if let Step::Each { steps, .. } = step
            // Two rows with the same keys draw apart from each other.
            && !draw_for_each(steps, held)
            && let Some(mut found) = Free::of(steps, held, || self.fresh())
        {
            *steps = std::mem::take(&mut found.steps);
            let then = std::mem::take(&mut found.then);
            found.then = self.after(steps, then, held);
            *free = found;
        }
    }

    /// `then`, the steps after `steps`, for rows that have something in the places of
    /// `held` besides.
    fn after(&mut self, steps: &[Step], then: Vec<Step>, held: &BTreeSet<Slot>) -> Vec<Step> {
        let mut around = held.clone();
        for step in steps {
            mentions(&mut step.clone(), &mut around);
        }
        self.all(then, &around, Began::Many)
    }

    /// Has `step` find what it does for all of the rows around it at once, which have
    /// something in the places of `held`, if it is a query that goes by them.
    fn at_once(&mut self, step: &mut Step, held: &BTreeSet<Slot>) {
        let mark = self.next;
        let Step::Each {
            steps,
            fills,
            unmatched,
        } = step
        else {
            return;
        };
        if !reads_of(steps, held) || is_led(steps) {
            return;
        }
        let marked = Free {
            keys: vec![(mark, Expr::Bound(mark))],
            ..Free::default()
        };
        if let Some(marked) = marked.all(steps, held)
            && !marked.steps.is_empty()
        {
            self.next = mark.next();
            let then = self.after(&marked.steps, marked.then, held);
            *step = Step::Beside(Box::new(Beside {
                around: Around::Marked(mark),
                steps: marked.steps,
                fills: std::mem::take(fills),
                on: vec![[mark, mark]],
                misfit: Misfit::Refused,
                then,
                unmatched: *unmatched,
            }));
        }
    }

    /// The steps that join what `source` begins to the rows around it, as `same`
    /// says, and by the keys of `free` if it is one.
    fn joined(&mut self, source: Step, same: Same, free: Free) -> Vec<Step> {
        let mut steps = if let Step::Each { steps, .. } = source {
            steps
        } else {
            vec![source]
        };
        steps.extend(same.steps);
        let mut out = Vec::new();
        let mut on = Vec::new();
        for (there, other) in free.keys {
            let here = self.fresh();
            out.push(Step::Let(here, other));
            on.push([here, there]);
        }
        for [own, other] in same.keys {
            let [here, there] = [self.fresh(), self.fresh()];
            steps.push(Step::Let(there, own));
            out.push(Step::Let(here, other));
            on.push([here, there]);
        }
        out.push(Step::Beside(Box::new(Beside {
            around: Around::Nothing,
            steps,
            fills: same.own.into_iter().collect(),
            on,
            misfit: free.misfit.max(same.misfit),
            then: free.then,
            unmatched: same.unmatched,
        })));
        if !same.rest.is_empty() {
            out.push(Step::Filter(same.rest));
        }
        out
    }

    /// A place that no row has anything in.
    const fn fresh(&mut self) -> Slot {
        let slot = self.next;
        self.next = slot.next();
        slot
    }
}

/// What is found of a source of rows, the same for each of the rows around it.
#[derive(Clone)]
struct Same {
    /// The steps after the source that go by nothing else, and the places that
    /// all of them fill.
    steps: Vec<Step>,
    own: BTreeSet<Slot>,
    /// What is equal: something of it and something of the row around.
    keys: Vec<[Expr; 2]>,
    misfit: Misfit,
    /// What else is true of both.
    rest: Vec<Expr>,
    /// How many steps after the source these are.
    taken: usize,
    unmatched: Unmatched,
}

impl Same {
    /// What `source` and those of `ahead` that go by it alone find, for rows that
    /// have something in the places of `held`; `None` if it is not the same for each
    /// of these, or that is no help.
    fn of(source: &Step, ahead: &[Step], held: &BTreeSet<Slot>) -> Option<Self> {
        if reads_of(std::slice::from_ref(source), held) {
            return None;
        }
        let mut same = Self {
            steps: Vec::new(),
            own: source.places().into_iter().collect(),
            keys: Vec::new(),
            misfit: Misfit::Refused,
            rest: Vec::new(),
            taken: 0,
            unmatched: Unmatched::Dropped,
        };
        if let Step::Each { unmatched, .. } = source {
            same.unmatched = *unmatched;
        } else if !matches!(
            source,
            Step::Scan(..) | Step::Lookup(..) | Step::Along(..) | Step::Unnest { .. }
        ) {
            return None;
        }
        if same.unmatched == Unmatched::Kept {
            return Some(same);
        }
        same.conditions(ahead, held);
        let is_query = matches!(source, Step::Each { .. });
        let first = (is_query || !same.steps.is_empty()).then(|| same.clone());
        // An edge that leads on from it is as much of it.
        while same.keys.is_empty()
            && same.rest.is_empty()
            && let Some(Step::Hop(hop)) = ahead.get(same.taken)
            && same.follows(hop, held)
        {
            same.steps.push(Step::Hop(hop.clone()));
            same.taken = same.taken.saturating_add(1);
            same.conditions(ahead, held);
        }
        if same.keys.is_empty() {
            first
        } else {
            Some(same)
        }
    }

    /// Takes the conditions that are next of `ahead`.
    fn conditions(&mut self, ahead: &[Step], held: &BTreeSet<Slot>) {
        let mut own = Vec::new();
        while let Some(Step::Filter(conditions)) = ahead.get(self.taken) {
            self.taken = self.taken.saturating_add(1);
            for fact in conditions.iter().flat_map(facts) {
                own.extend(self.taken_in(fact, held));
            }
        }
        if !own.is_empty() {
            self.steps.push(Step::Filter(own));
        }
    }

    /// Notes what `fact` says of both; gives it back if it is of what is found alone.
    fn taken_in(&mut self, fact: &Expr, held: &BTreeSet<Slot>) -> Option<Expr> {
        if self.is_own(fact) {
            return Some(fact.clone());
        }
        if let Some(key) = self.key(fact, held) {
            self.keys.push(key);
            self.misfit = self.misfit.max(Misfit::of(fact));
        } else {
            self.rest.push(fact.clone());
        }
        None
    }

    /// Whether `expr` is made of what is found alone.
    fn is_own(&self, expr: &Expr) -> bool {
        let read = read(expr);
        !read.is_empty() && read.is_subset(&self.own)
    }

    /// What `fact` says to be equal, of what is found and of a row around it.
    fn key(&self, fact: &Expr, held: &BTreeSet<Slot>) -> Option<[Expr; 2]> {
        equal(fact, |own, around| {
            self.is_own(own) && read(around).is_subset(held)
        })
    }

    /// Whether `hop` leads from what is found to what is not in a row by then; if
    /// so, that is found as well.
    fn follows(&mut self, hop: &Hop, held: &BTreeSet<Slot>) -> bool {
        let lands = |landing: Landing| match landing {
            Landing::Fill(slot) => !held.contains(&slot),
            Landing::Meet(slot) => self.own.contains(&slot),
        };
        let follows = hop.reach == Reach::One
            && self.own.contains(&hop.from)
            && [Some(hop.to), hop.edge].into_iter().flatten().all(lands);
        if follows {
            self.own.extend(Step::Hop(hop.clone()).places());
        }
        follows
    }
}

/// A query within another that reads nothing of the rows around it.
#[derive(Default)]
struct Free {
    steps: Vec<Step>,
    /// Where each row that it finds has what is equal to something of the row
    /// around it.
    keys: Vec<(Slot, Expr)>,
    misfit: Misfit,
    /// The steps for those with the same keys apart from others.
    then: Vec<Step>,
}

impl Free {
    /// `steps`, of rows that have something in the places of `held`; `None` if they
    /// go by more of these than what is equal. `fresh` gives places that no row has
    /// anything in.
    fn of(steps: &[Step], held: &BTreeSet<Slot>, mut fresh: impl FnMut() -> Slot) -> Option<Self> {
        let mut free = Self::default();
        for (at, step) in steps.iter().enumerate() {
            if let Step::Filter(conditions) = step {
                free.conditions(conditions, held, &mut fresh)?;
            } else if reads_of(std::slice::from_ref(step), held) {
                return None;
            } else if let Some(carried) = free.carried(step) {
                free.steps.push(carried);
            } else {
                return free.ended(steps.get(at..)?, held);
            }
        }
        Some(free)
    }

    /// This with all of `steps`, which may go by the rows around them as they like while
    /// they are for each row by itself.
    fn all(mut self, steps: &[Step], held: &BTreeSet<Slot>) -> Option<Self> {
        let carried = steps.iter().map_while(|step| self.carried(step));
        self.steps = carried.collect();
        let then = steps.get(self.steps.len()..)?;
        self.ended(then, held)
    }

    /// This with the steps `then`, which are for the rows of one key; `None` if they
    /// go by the rows around them.
    fn ended(mut self, then: &[Step], held: &BTreeSet<Slot>) -> Option<Self> {
        // What is beside those of one key is not there for each of them.
        let is_beside = |step: &Step| matches!(step, Step::Combine { .. });
        if reads_of(then, held) || then.iter().any(is_beside) {
            return None;
        }
        self.then = then.to_vec();
        Some(self)
    }

    /// Takes `conditions`, which are next.
    fn conditions(
        &mut self,
        conditions: &[Expr],
        held: &BTreeSet<Slot>,
        mut fresh: impl FnMut() -> Slot,
    ) -> Option<()> {
        let mut own = Vec::new();
        let mut keys = Vec::new();
        for fact in conditions.iter().flat_map(facts) {
            if read(fact).is_disjoint(held) {
                own.push(fact.clone());
            } else {
                let [within, around] = key(fact, held)?;
                let place = fresh();
                keys.push(Step::Let(place, within));
                self.keys.push((place, around));
                self.misfit = self.misfit.max(Misfit::of(fact));
            }
        }
        if !own.is_empty() {
            self.steps.push(Step::Filter(own));
        }
        self.steps.extend(keys);
        Some(())
    }

    /// `step`, with the keys so far in the rows that come of it; `None` if it does
    /// otherwise for more rows than those of one key.
    fn carried(&self, step: &Step) -> Option<Step> {
        if self.keys.is_empty() {
            return Some(step.clone());
        }
        if let Step::Project(columns, Repeats::Kept) = step {
            let keys = self.keys.iter();
            let keys = keys.map(|(place, _)| (*place, Expr::Bound(*place)));
            let columns = columns.iter().cloned().chain(keys);
            return Some(Step::Project(columns.collect(), Repeats::Kept));
        }
        // Those of each row stay its own, whatever is drawn for it.
        let is_carried = step.is_by_row()
            || matches!(
                step,
                Step::Draw(..) | Step::Optional(_) | Step::Pair { .. } | Step::Each { .. }
            );
        (is_carried && !matches!(step, Step::Alike { .. })).then(|| step.clone())
    }
}

/// What `fact` says to be equal, of what is found and of a row around it, which has
/// something in the places of `held`.
fn key(fact: &Expr, held: &BTreeSet<Slot>) -> Option<[Expr; 2]> {
    if read(fact).is_subset(held) {
        return Some([Expr::Constant(Value::Bool(true)), fact.clone()]);
    }
    equal(fact, |within, around| {
        read(within).is_disjoint(held) && read(around).is_subset(held)
    })
}

/// The places that `expr` reads.
fn read(expr: &Expr) -> BTreeSet<Slot> {
    let mut read = BTreeSet::new();
    reads(&mut expr.clone(), &mut read);
    read
}

/// Whether the first few of the rows that `steps` find are wanted, by an order that an
/// index of edges may have them in ([`super::ranked`]).
fn is_led(steps: &[Step]) -> bool {
    let sort = steps.iter().position(|step| matches!(step, Step::Sort(_)));
    let Some((found, after)) = sort.and_then(|sort| steps.split_at_checked(sort)) else {
        return false;
    };
    let is_of_edges = |step: &Step| matches!(step, Step::Hop(_) | Step::Near(..));
    first_of(after.get(1..).unwrap_or_default()).is_some() && found.iter().any(is_of_edges)
}

/// Whether `steps` give their rows values that nobody can tell before, for rows around them
/// that have something in the places of `held`. A query within them that goes by none of
/// their rows draws for all of these at once, whichever asks.
fn draw_for_each(steps: &[Step], held: &BTreeSet<Slot>) -> bool {
    let mut around = held.clone();
    for step in steps {
        let is_once = matches!(step, Step::Each { steps: own, .. } if !reads_of(own, &around));
        if step.draws() && !is_once {
            return true;
        }
        mentions(&mut step.clone(), &mut around);
    }
    false
}

/// Whether `steps` read or fill any of the places of `held`.
fn reads_of(steps: &[Step], held: &BTreeSet<Slot>) -> bool {
    let mut mentioned = BTreeSet::new();
    for step in steps {
        mentions(&mut step.clone(), &mut mentioned);
    }
    !mentioned.is_disjoint(held)
}

/// The sides of `fact`, if it says that two values are equal, in the order in which
/// `is_apart` is true of them.
fn equal(fact: &Expr, is_apart: impl Fn(&Expr, &Expr) -> bool) -> Option<[Expr; 2]> {
    let Expr::Apply(function, sides) = fact else {
        return None;
    };
    if function.in_gql() != Function::Compare(CmpOp::Eq) {
        return None;
    }
    let [left, right] = sides.as_slice() else {
        return None;
    };
    [[left, right], [right, left]]
        .into_iter()
        .find(|[one, other]| is_apart(one, other))
        .map(|apart| apart.map(Expr::clone))
}

/// All that `condition` says, each by itself.
fn facts(condition: &Expr) -> Vec<&Expr> {
    if let Expr::And(both) = condition {
        both.iter().flat_map(facts).collect()
    } else {
        vec![condition]
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::{CmpOp, SetOp};

    use super::beside;
    use crate::plan::change::Drawing;
    use crate::plan::expr::{Expr, Function};
    use crate::plan::{
        Along, Around, Branch, Hop, Landing, Listed, Reach, Repeats, Slot, Step, Taken, Unmatched,
    };

    /// How often what is for rows `around` is asked for.
    const fn asked(around: Around) -> &'static str {
        match around {
            Around::Nothing => "Once",
            Around::Marked(_) => "Marked",
        }
    }

    /// The names of `steps`, with those within them.
    fn shape(steps: &mut [Step]) -> String {
        let mut names = Vec::new();
        for step in steps {
            let name = format!("{step:?}");
            let name = name.chars().take_while(|char| char.is_alphabetic());
            let mut name = if let Step::Beside(beside) = step {
                asked(beside.around).to_owned()
            } else {
                name.collect::<String>()
            };
            for within in step.within() {
                name = format!("{name}({})", shape(within));
            }
            names.push(name);
        }
        names.join(" ")
    }

    fn slot(number: usize) -> Slot {
        let mut slots = std::iter::successors(Some(Slot::FIRST), |slot| Some(slot.next()));
        slots.nth(number).unwrap()
    }

    fn scan(place: usize) -> Step {
        Step::Scan(slot(place), Listed::Every)
    }

    fn compared(op: CmpOp, sides: [usize; 2]) -> Expr {
        let sides = sides.map(|side| Expr::Bound(slot(side)));
        Expr::Apply(Function::Compare(op), sides.into())
    }

    fn filter(op: CmpOp, sides: [usize; 2]) -> Step {
        Step::Filter(vec![compared(op, sides)])
    }

    /// A condition whose second side goes by both rows.
    fn mixed() -> Step {
        let sides = vec![Expr::Bound(slot(1)), compared(CmpOp::Lt, [0, 1])];
        Step::Filter(vec![Expr::Apply(Function::Compare(CmpOp::Eq), sides)])
    }

    fn each(steps: Vec<Step>) -> Step {
        Step::Each {
            steps,
            fills: vec![slot(1)],
            unmatched: Unmatched::Dropped,
        }
    }

    fn first() -> [Step; 2] {
        let most = Some(Expr::Constant(Value::Int64(1)));
        [Step::Sort(Vec::new()), Step::Slice { skip: None, most }]
    }

    /// What comes of a query of `within` for each row of a scan.
    fn within(within: Vec<Step>) -> String {
        shape(&mut beside(vec![scan(0), each(within)]))
    }

    #[test]
    fn a_table_is_joined_by_what_is_equal_and_the_rest_comes_after() {
        let both = [
            compared(CmpOp::Eq, [0, 1]),
            compared(CmpOp::Lt, [0, 1]),
            compared(CmpOp::Lt, [1, 1]),
        ];
        let steps = vec![scan(0), scan(1), Step::Filter(both.into())];
        let joined = shape(&mut beside(steps));
        assert_eq!(joined, "Scan Let Once(Scan Filter Let)() Filter");
        // One row need not be told from others.
        let alone = shape(&mut beside(vec![scan(1), filter(CmpOp::Eq, [1, 1])]));
        assert_eq!(alone, "Scan Filter");
        // What is equal has to be of one and of the other.
        let across = vec![scan(0), scan(1), mixed()];
        assert_eq!(shape(&mut beside(across)), "Scan Scan Filter");
        // There is no more of each than of all.
        let pairs = shape(&mut beside(vec![scan(0), scan(1)]));
        assert_eq!(pairs, "Scan Scan");
    }

    #[test]
    fn what_a_branch_finds_is_of_the_row_it_leads_to() {
        let branch = Step::Optional(Branch {
            mark: slot(3),
            steps: vec![scan(2)],
        });
        let asking = |of: usize| {
            let asked = each(vec![scan(1), filter(CmpOp::Lt, [1, of])]);
            shape(&mut beside(vec![scan(0), branch.clone(), asked]))
        };
        assert_eq!(asking(1), "Scan Optional(Scan) Once(Scan Filter)()");
        assert_eq!(asking(2), "Scan Optional(Scan) Marked(Scan Filter)()");
    }

    #[test]
    fn an_edge_leads_on_from_what_is_joined() {
        let hop = |from, to| {
            Step::Hop(Hop {
                from: slot(from),
                to,
                edge: None,
                along: Along::Out,
                taken: Taken::None,
                reach: Reach::One,
                closing: Vec::new(),
                toward: None,
            })
        };
        let joined = |step, sides| {
            let steps = vec![scan(0), scan(3), scan(1), step, filter(CmpOp::Eq, sides)];
            shape(&mut beside(steps))
        };
        let own = joined(hop(1, Landing::Fill(slot(2))), [3, 2]);
        assert_eq!(own, "Scan Scan Let Once(Scan Hop Let)()");
        let of_another = joined(hop(0, Landing::Fill(slot(2))), [3, 2]);
        assert_eq!(of_another, "Scan Scan Scan Hop Filter");
        let to_another = joined(hop(1, Landing::Meet(slot(0))), [3, 1]);
        assert_eq!(to_another, "Scan Scan Scan Hop Filter");
    }

    #[test]
    fn a_pair_whose_right_goes_by_nothing_is_joined() {
        let branch = |mark, steps| Branch {
            mark: slot(mark),
            steps,
        };
        let pair = |right| {
            let pair = Step::Pair {
                left: branch(3, vec![scan(1)]),
                right: branch(4, right),
                fills: vec![slot(2)],
            };
            shape(&mut beside(vec![scan(0), pair, filter(CmpOp::Eq, [1, 2])]))
        };
        assert_eq!(pair(vec![scan(2)]), "Scan Scan Let Once(Scan Let)()");
        let by_another = vec![scan(2), filter(CmpOp::Lt, [0, 2])];
        assert_eq!(pair(by_another), "Scan Pair(Scan)(Scan Filter) Filter");
    }

    #[test]
    fn a_query_that_is_told_what_is_equal_is_asked_once_for_each_value() {
        let equal = || vec![scan(1), filter(CmpOp::Eq, [1, 0])];
        assert_eq!(within(equal()), "Scan Let Once(Scan Let)()");
        let mut some = equal();
        some.extend(first());
        assert_eq!(within(some), "Scan Let Once(Scan Let)(Sort Slice)");
        assert_eq!(within(vec![scan(1), mixed()]), "Scan Marked(Scan Filter)()");
        // What finds something else for each is asked for many at once.
        let less = || vec![scan(1), filter(CmpOp::Lt, [1, 0])];
        assert_eq!(within(less()), "Scan Marked(Scan Filter)()");
        let mut few = less();
        few.extend(first());
        assert_eq!(within(few), "Scan Marked(Scan Filter)(Sort Slice)");
        // For one row, there is nothing to put together.
        let one = shape(&mut beside(vec![each(equal())]));
        assert_eq!(one, "Each(Scan Filter)");
    }

    #[test]
    fn what_is_drawn_for_a_row_is_not_that_of_others_like_it() {
        let draw = || Step::Draw(slot(5), Drawing::Fraction);
        let less = || filter(CmpOp::Lt, [1, 0]);
        let drawn = within(vec![scan(1), less(), draw()]);
        assert_eq!(drawn, "Scan Marked(Scan Filter Draw)()");
        // Without it, what is equal is asked for once for each value.
        let equal = || filter(CmpOp::Eq, [1, 0]);
        assert_eq!(
            within(vec![scan(1), equal(), draw()]),
            "Scan Marked(Let Once(Scan Let)() Draw)()"
        );
        // A query of its own in there goes by none of the rows: it is asked once.
        let within_it = vec![scan(1), each(vec![scan(2), draw()]), equal()];
        assert_eq!(
            within(within_it),
            "Scan Let Once(Scan Each(Scan Draw) Let)()"
        );
    }

    #[test]
    fn a_query_that_goes_by_its_row_to_the_end_is_asked_for_each() {
        let ends = |last| {
            let [sort, slice] = first();
            within(vec![scan(1), filter(CmpOp::Eq, [1, 0]), sort, slice, last])
        };
        assert_eq!(
            ends(filter(CmpOp::Lt, [1, 0])),
            "Scan Each(Scan Filter Sort Slice Filter)"
        );
        let combined = Step::Combine {
            how: SetOp::Union,
            with: vec![scan(1)],
            columns: vec![(slot(1), slot(1))],
        };
        assert_eq!(
            ends(combined),
            "Scan Each(Scan Filter Sort Slice Combine(Scan))"
        );
        let sorted = first().into_iter().chain([filter(CmpOp::Lt, [1, 0])]);
        assert_eq!(within(sorted.collect()), "Scan Each(Sort Slice Filter)");
    }

    #[test]
    fn the_first_edges_of_each_are_left_for_an_index() {
        let hop = Step::Hop(Hop {
            from: slot(0),
            to: Landing::Fill(slot(1)),
            edge: None,
            along: Along::Out,
            taken: Taken::None,
            reach: Reach::One,
            closing: Vec::new(),
            toward: None,
        });
        let [sort, slice] = first();
        let some = within(vec![hop.clone(), sort.clone(), slice]);
        assert_eq!(some, "Scan Each(Hop Sort Slice)");
        let all = within(vec![hop, sort]);
        assert_eq!(all, "Scan Marked(Hop)(Sort)");
    }

    #[test]
    fn keys_stay_in_rows_of_other_columns() {
        let project = |repeats| Step::Project(vec![(slot(1), Expr::Bound(slot(1)))], repeats);
        let of = |repeats| {
            let steps = vec![scan(1), filter(CmpOp::Eq, [1, 0]), project(repeats)];
            beside(vec![scan(0), each(steps)])
        };
        let mut kept = of(Repeats::Kept);
        assert_eq!(shape(&mut kept), "Scan Let Once(Scan Let Project)()");
        let Some(Step::Beside(beside)) = kept.last() else {
            panic!("{kept:?}");
        };
        let Some(Step::Project(columns, _)) = beside.steps.last() else {
            panic!("{kept:?}");
        };
        let [[_, there]] = beside.on.as_slice() else {
            panic!("{kept:?}");
        };
        assert!(columns.contains(&(*there, Expr::Bound(*there))));
        let mut distinct = of(Repeats::Dropped);
        assert_eq!(shape(&mut distinct), "Scan Let Once(Scan Let)(Project)");
    }
}
