//! What a query does, for whoever asks: `EXPLAIN`.
//!
//! The steps of a [`Plan`] take rows one after another. `PostgreSQL` tells of a
//! plan as a tree, where what takes rows is above what they come from, and its
//! clients read that. This is such a tree of the steps, by the names that
//! `PostgreSQL` has for what is alike.

mod wording;

use std::collections::BTreeMap;
use std::{fmt, iter};

use leaph_gql::Value;
use leaph_gql::ast::SetOp;
use leaph_gql_planner::plan::PathEnds;
use oleaph_data::Likeness;

use self::wording::Wording;
use crate::catalog::Catalog;
use crate::catalog::index::part::Part;
use crate::catalog::index::{Index, IndexId};
use crate::parsed::{Parsed, Unfit};
use crate::plan::access::compared_alone;
use crate::plan::change::{Apart, Change, Merge, Met};
use crate::plan::expr::{Expr, Fold};
use crate::plan::looking::{
    Alike, Candidates, Closest, Counts, Labeled, Lookup, Nearest, Nearness, Onward,
};
use crate::plan::lower::{Purpose, Refused};
use crate::plan::searched::Search;
use crate::plan::window::Window;
use crate::plan::{
    Along, Around, Aside, Beside, Branch, Chosen, Fixpoint, Grown, Hop, Landing, Leading, Listed,
    Measure, Once, Plan, Reach, Repeats, Score, Sets, Slot, Step, SystemQuery, Taken, Unmatched,
    Walks, Worded,
};

/// What stands for the rows that a change beside a query came to.
const CHANGED: &str = "(changed)";

/// What stands for the newest rows of a recursive query.
const NEWEST: &str = "(newest)";

/// What is told in the first line of what does something.
const IN_TITLE: [&str; 3] = ["Alias", "Command", "Join Type"];

/// One thing that a query does, above what its rows come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explained {
    kind: &'static str,
    of: Option<String>,
    index: Option<String>,
    told: Vec<(&'static str, Telling)>,
    from: Vec<Self>,
}

/// What is told of one thing that a query does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is one, or a list")]
pub enum Telling {
    /// This.
    One(String),
    /// Each of these.
    Each(Vec<String>),
}

impl Explained {
    /// How many steps are told of at most.
    const MOST_STEPS: usize = 2048;

    /// What `parsed` does by the names in `catalog`, with the values of
    /// `parameters`.
    ///
    /// # Errors
    ///
    /// [`Unfit`], for one that cannot run.
    pub fn of(
        parsed: &Parsed,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Self, Unfit> {
        let purpose = if parsed.is_edit() {
            Purpose::Change(parsed.ending())
        } else {
            Purpose::Read(parsed.ending())
        };
        match parsed.answered(purpose, catalog, parameters) {
            // Each step is told of within the one after it.
            Ok((lowered, _)) if Step::count(&lowered.plan.steps) > Self::MOST_STEPS => {
                Err(Refused::TooLong(Self::MOST_STEPS).into())
            }
            Ok((lowered, _)) => Ok(Self::plan(&lowered.plan, catalog)),
            Err(Unfit::System(query)) => Ok(Self::system(&query)),
            Err(unfit) => Err(unfit),
        }
    }

    /// What `query` does.
    fn system(query: &SystemQuery) -> Self {
        Self::plan(query.plan(), crate::catalog::system::names())
    }

    fn plan(plan: &Plan, catalog: &Catalog) -> Self {
        Telltale(Wording::new(catalog)).steps(&plan.steps)
    }

    /// What it is called.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// The table that it reads or changes, if it is of one.
    #[must_use]
    pub fn of_table(&self) -> Option<&str> {
        self.of.as_deref()
    }

    /// The index that it reads, if it does.
    #[must_use]
    pub fn index(&self) -> Option<&str> {
        self.index.as_deref()
    }

    /// What else there is to tell of it, each after what that is.
    pub fn told(&self) -> impl Iterator<Item = (&'static str, &Telling)> {
        self.told.iter().map(|(what, telling)| (*what, telling))
    }

    /// What its rows come from.
    #[must_use]
    pub fn from(&self) -> &[Self] {
        &self.from
    }

    /// One of a `kind`, which takes the rows of each `from`.
    fn over(kind: &'static str, from: impl IntoIterator<Item = Self>) -> Self {
        Self {
            kind,
            of: None,
            index: None,
            told: Vec::new(),
            from: from.into_iter().collect(),
        }
    }

    /// It, of the table `name`.
    fn table(self, name: String) -> Self {
        Self {
            of: Some(name),
            ..self
        }
    }

    /// It, of which `telling` says `what`.
    fn tell(mut self, what: &'static str, telling: impl Into<Telling>) -> Self {
        self.told.push((what, telling.into()));
        self
    }

    /// It, which leaves out what `condition` is not true of.
    fn filtered(mut self, condition: String) -> Self {
        let filter = self.told.iter_mut().find(|(what, _)| *what == "Filter");
        if let Some((_, Telling::One(filter))) = filter {
            *filter = format!("({filter} AND {condition})");
            self
        } else {
            self.tell("Filter", condition)
        }
    }

    /// Writes its lines, which begin after so many blanks.
    fn lines(&self, blanks: usize, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.title(f)?;
        let told = self.told.iter();
        for (what, telling) in told.filter(|(what, _)| !IN_TITLE.contains(what)) {
            write!(f, "\n{:blanks$}  {what}: {telling}", "")?;
        }
        let within = blanks.saturating_add(6);
        for from in &self.from {
            write!(f, "\n{:blanks$}  ->  ", "")?;
            from.lines(within, f)?;
        }
        Ok(())
    }

    /// Writes its first line.
    fn title(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let is_left = self.one("Join Type") == Some("Left");
        match (self.kind, is_left) {
            ("Hash Join", true) => write!(f, "Hash Left Join")?,
            (kind, true) => write!(f, "{kind} Left Join")?,
            (kind, false) => write!(f, "{kind}")?,
        }
        if let Some(command) = self.one("Command") {
            write!(f, " {command}")?;
        }
        if let Some(index) = &self.index {
            write!(f, " using {index}")?;
        }
        if let Some(of) = &self.of {
            write!(f, " on {of}")?;
        }
        self.one("Alias")
            .map_or(Ok(()), |alias| write!(f, " {alias}"))
    }

    /// What it tells as the one `wanted`.
    fn one(&self, wanted: &str) -> Option<&str> {
        let told = self.told.iter().find(|(what, _)| *what == wanted);
        told.and_then(|(_, telling)| match telling {
            Telling::One(one) => Some(one.as_str()),
            Telling::Each(_) => None,
        })
    }
}

impl fmt::Display for Explained {
    /// A line for each thing that is told, as `PostgreSQL` writes them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.lines(0, f)
    }
}

impl fmt::Display for Telling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::One(one) => write!(f, "{one}"),
            Self::Each(each) => write!(f, "{}", each.join(", ")),
        }
    }
}

impl From<String> for Telling {
    fn from(one: String) -> Self {
        Self::One(one)
    }
}

impl From<Vec<String>> for Telling {
    fn from(each: Vec<String>) -> Self {
        Self::Each(each)
    }
}

/// What tells of steps, one after another.
struct Telltale<'c>(Wording<'c>);

impl Telltale<'_> {
    /// What `steps` do, from one row of nothing or from each row around them.
    fn steps(&mut self, steps: &[Step]) -> Explained {
        let told = steps.iter().fold(None, |from, step| self.step(from, step));
        told.unwrap_or_else(nothing)
    }

    /// What `step` does after `from`, if anything was done before it.
    fn step(&mut self, from: Option<Explained>, step: &Step) -> Option<Explained> {
        Some(match step {
            Step::Scan(slot, listed) => {
                let scan = self.found(*slot, "Seq Scan", *listed);
                Self::beside(from, scan)
            }
            Step::Census(listed, times) => {
                let scan = self.found(*times, "Count Scan", *listed);
                self.0.hold(*times, "count(*)".to_owned());
                Self::beside(from, scan)
            }
            Step::Seek(slot, ids) => Self::beside(from, self.sought(*slot, ids)),
            Step::Lookup(slot, label, lookup, _) => {
                let scan = self.found(*slot, "Index Scan", Listed::With(*label));
                Self::beside(from, self.looked(scan, lookup))
            }
            Step::Worded(worded) => Self::beside(from, self.worded(worded)),
            Step::Nearest(nearest) => self.nearest(from, nearest),
            Step::Closest(closest) => Self::beside(from, self.closest(closest)),
            Step::Score(score) => {
                self.0.hold(score.slot, self.scored(score));
                return from;
            }
            Step::Hop(hop) => Self::beside(from, self.hop("Edge Scan", hop)),
            Step::Search(search) => Self::beside(from, self.searched(search)),
            Step::Tally(hop, times) => {
                let scan = self.hop("Edge Count Scan", hop);
                self.0.hold(*times, "count(*)".to_owned());
                Self::beside(from, scan)
            }
            Step::Along(hop, lookup) | Step::Near(hop, lookup) => {
                Self::beside(from, self.near(hop, lookup))
            }
            Step::Page(hop, reading, _) => Self::beside(from, self.near(hop, &reading.into())),
            Step::Leading(leading) => self.leading(from, leading),
            Step::Filter(all) => {
                let from = from.unwrap_or_else(nothing);
                let all = all.iter().map(|condition| self.0.expr(condition));
                all.fold(from, Explained::filtered)
            }
            Step::Let(slot, value) => {
                self.0.hold(*slot, self.0.expr(value));
                return from;
            }
            Step::Unnest {
                entry,
                list,
                number,
                ..
            } => {
                let number = number.map(|(slot, _)| slot);
                Self::beside(from, self.unnest(list, (*entry, number)))
            }
            Step::DistinctEdges(edges) => self.apart(from, "ALL_DIFFERENT", edges.iter()),
            Step::DistinctNodes(start, edges, ends) => {
                let mode = path_mode(Once::Vertices(*ends));
                self.apart(from, mode, iter::once(start).chain(edges))
            }
            Step::Optional(branch) => self.each(from, &branch.steps, Unmatched::Kept),
            Step::Pair { left, right, .. } => {
                let parts = [left, right].map(|branch: &Branch| self.steps(&branch.steps));
                let pair = Explained::over("Nested Loop", parts);
                Self::beside(from, pair)
            }
            Step::Each {
                steps, unmatched, ..
            } => self.each(from, steps, *unmatched),
            Step::Beside(beside) => self.joined(from, (beside, beside.unmatched)),
            Step::Fixpoint(fixpoint) => {
                let union = self.fixpoint(fixpoint);
                Self::beside(from, union)
            }
            Step::Aside(aside) => self.aside(from, aside),
            Step::Current => return from,
            Step::Fold {
                by,
                sets,
                folds,
                times,
            } => self.fold(from, (by, sets.as_ref()), (folds, *times)),
            Step::Alike { times, .. } => {
                if let Some(times) = times {
                    self.0.hold(*times, "count(*)".to_owned());
                }
                return from;
            }
            Step::Project(columns, repeats) => return self.project(from, columns, *repeats),
            Step::Window(window) => self.window(from, window),
            Step::Sort(keys) => {
                let keys: Vec<_> = keys.iter().map(|key| self.0.key(key)).collect();
                Explained::over("Sort", from).tell("Sort Key", keys)
            }
            Step::Slice { skip, most } => self.slice(from, [most.as_ref(), skip.as_ref()]),
            Step::Combine { how, with, .. } => self.combined(from, *how, with),
            Step::Draw(slot, _) => {
                self.0.hold(*slot, "drawn".to_owned());
                return from;
            }
            Step::Change(change, _) => return self.change(from, change),
            Step::Merge(branch, merge) => self.merge(from, branch, merge),
        })
    }

    /// Those rows of `from` in which `what` is so of the elements in `slots`.
    fn apart<'s>(
        &self,
        from: Option<Explained>,
        what: &str,
        slots: impl Iterator<Item = &'s Slot>,
    ) -> Explained {
        let slots: Vec<_> = slots.map(|slot| self.0.slot(*slot)).collect();
        let from = from.unwrap_or_else(nothing);
        from.filtered(format!("{what}({})", slots.join(", ")))
    }

    /// As many rows of `from` as the first of these says, after as many as the
    /// second does.
    fn slice(&self, from: Option<Explained>, [most, skip]: [Option<&Expr>; 2]) -> Explained {
        let numbers = [("Limit", most), ("Offset", skip)].into_iter();
        let numbers = numbers.filter_map(|(what, number)| Some((what, self.0.expr(number?))));
        numbers.fold(Explained::over("Limit", from), |limit, (what, number)| {
            limit.tell(what, number)
        })
    }

    /// The entries of `list`, which are put into a place, each with its number if
    /// that has one.
    fn unnest(&mut self, list: &Expr, (entry, number): (Slot, Option<Slot>)) -> Explained {
        let list = self.0.expr(list);
        let (kind, name) = match list.as_str() {
            CHANGED => ("CTE Scan", "changed"),
            NEWEST => ("WorkTable Scan", "newest"),
            _ => ("Function Scan", "unnest"),
        };
        self.0.hold(entry, self.0.apart(name));
        if let Some(slot) = number {
            self.0.hold(slot, self.0.apart("ordinality"));
        }
        let scan = Explained::over(kind, None).table(name.to_owned());
        if name == "unnest" {
            scan.tell("Function Call", format!("unnest({list})"))
        } else {
            scan
        }
    }

    /// `from`, each row with those that `steps` find of it.
    fn each(&mut self, from: Option<Explained>, steps: &[Step], unmatched: Unmatched) -> Explained {
        // Rows that are found beside others are joined to those around them.
        let first = steps
            .iter()
            .position(|step| !matches!(step, Step::Let(..)))
            .unwrap_or_default();
        let (told, found) = steps.split_at_checked(first).unwrap_or_default();
        if let (true, [Step::Beside(beside), rest @ ..]) = (from.is_some(), found)
            && rest
                .iter()
                .all(|step| matches!(step, Step::Let(..) | Step::Project(_, Repeats::Kept)))
        {
            let from = told.iter().fold(from, |from, step| self.step(from, step));
            let mut join = Some(self.joined(from, (beside, unmatched)));
            for step in rest {
                join = self.step(join, step);
            }
            return join.unwrap_or_else(nothing);
        }
        let within = self.steps(steps);
        match from {
            Some(from) => Explained::over("Nested Loop", [from, within])
                .tell("Join Type", join_type(unmatched)),
            None => within,
        }
    }

    /// What `aside` changes beside `from`.
    fn aside(&mut self, from: Option<Explained>, aside: &Aside) -> Explained {
        let made = self.steps(&aside.steps);
        self.0.hold(aside.rows, CHANGED.to_owned());
        let made = Explained::over("CTE", [made]);
        Explained::over("Append", iter::once(made).chain(from))
    }

    /// Rows of `columns` alone.
    fn project(
        &mut self,
        from: Option<Explained>,
        columns: &[(Slot, Expr)],
        repeats: Repeats,
    ) -> Option<Explained> {
        let told = columns.iter().map(|(_, value)| self.0.expr(value));
        let told: Vec<_> = told.collect();
        for ((slot, _), words) in columns.iter().zip(&told) {
            self.0.hold(*slot, words.clone());
        }
        match repeats {
            Repeats::Kept => from,
            Repeats::Dropped => {
                Some(Explained::over("HashAggregate", from).tell("Group Key", told))
            }
        }
    }

    /// The rows of `from` and those of `with`, put together as `how` says.
    fn combined(&mut self, from: Option<Explained>, how: SetOp, with: &[Step]) -> Explained {
        // The other query begins with the rows that this one did, and has the
        // same places for its own.
        let held = self.0.held();
        let with = self.steps(with);
        self.0.hold_again(held);
        let (kind, command) = match how {
            SetOp::UnionAll => ("Append", None),
            SetOp::Union | SetOp::UnionDistinct => ("Unique", None),
            SetOp::Except | SetOp::ExceptDistinct => ("HashSetOp", Some("Except")),
            SetOp::ExceptAll => ("HashSetOp", Some("Except All")),
            SetOp::Intersect | SetOp::IntersectDistinct => ("HashSetOp", Some("Intersect")),
            SetOp::IntersectAll => ("HashSetOp", Some("Intersect All")),
            SetOp::Otherwise => ("Append", Some("Otherwise")),
        };
        let both = Explained::over(kind, from.into_iter().chain([with]));
        match command {
            Some(command) => both.tell("Command", command.to_owned()),
            None => both,
        }
    }

    /// `found` for each row of `from`.
    fn beside(from: Option<Explained>, found: Explained) -> Explained {
        match from {
            Some(from) => Explained::over("Nested Loop", [from, found]),
            None => found,
        }
    }

    /// The name of what is `listed`.
    fn listed(&self, listed: Listed) -> String {
        match listed {
            Listed::Every => "vertices".to_owned(),
            Listed::None => "nothing".to_owned(),
            Listed::With(label) => {
                let name = self.0.catalog().node_label_name(label);
                name.map_or_else(|| "vertices".to_owned(), |name| self.0.own(name))
            }
        }
    }

    /// A scan, one of a `kind`, of what is `listed`, a row of which `slot` holds.
    fn found(&mut self, slot: Slot, kind: &'static str, listed: Listed) -> Explained {
        let name = self.listed(listed);
        // Tables of the system have a schema before their name.
        let own = name.rsplit_once('.').map_or(&*name, |(_, own)| own);
        let row = self.0.apart(own);
        self.0.hold(slot, row.clone());
        let is_alone = row == own;
        let scan = Explained::over(kind, None).table(name);
        if is_alone {
            scan
        } else {
            scan.tell("Alias", row)
        }
    }

    /// What finds the vertex of `id`, which goes into `slot`.
    fn sought(&mut self, slot: Slot, ids: &Alike) -> Explained {
        let id = self.0.alike("_id", ids);
        self.0.hold(slot, "vertex".to_owned());
        Explained::over("Id Scan", None).tell("Id Cond", id)
    }

    /// What finds the texts that some words are in.
    fn worded(&mut self, worded: &Worded) -> Explained {
        let score = &worded.score;
        let first = score.indexes.first();
        let listed = first.map_or(Listed::Every, |(label, _)| Listed::With(*label));
        let scan = Explained {
            index: self.index(score).map(|index| index.name().to_string()),
            ..self.found(worded.vertex, "Index Scan", listed)
        };
        let fit = self.scored(score);
        self.0.hold(score.slot, fit.clone());
        let has_others = matches!(&worded.best, Some(best) if best.others.is_some());
        let scan = if has_others {
            scan
        } else {
            scan.tell("Index Cond", format!("({fit} > 0)"))
        };
        match worded.best {
            Some(_) => scan.tell("Order By", format!("{fit} DESC")),
            None => scan,
        }
    }

    /// What finds the vertices of a label, those first that are nearest to something.
    fn closest(&mut self, closest: &Closest) -> Explained {
        let (index, property) = self.read(closest.index);
        let labeled = &closest.among;
        let scan = Explained {
            index,
            ..self.found(closest.vertex, "Index Scan", Listed::With(labeled.label))
        };
        let operator = match closest.shape.likeness() {
            Likeness::Cosine => "<=>",
            Likeness::Dot => "<#>",
            Likeness::Euclidean => "<->",
        };
        let vertex = self.0.slot(closest.vertex);
        let to = self.0.expr(&closest.to);
        let whose = labeled.whose.iter().map(|one| self.0.expr(one));
        let whose: Vec<_> = whose.collect();
        let scan = if whose.is_empty() {
            scan
        } else {
            scan.tell("Index Cond", between(&whose, " AND "))
        };
        scan.tell("Order By", format!("({vertex}.{property} {operator} {to})"))
    }

    /// What finds the vertices nearest to something, of those that it takes `from`
    /// other steps or of all that the index has.
    fn nearest(&mut self, from: Option<Explained>, nearest: &Nearest) -> Explained {
        let (called, property) = self.read(nearest.index);
        let to = self.0.expr(&nearest.to);
        let most = self.0.expr(&nearest.most);
        let (scan, others) = match &nearest.among {
            Candidates::Rows => (Explained::over("Vector Scan", from), None),
            Candidates::Labeled(labeled) => (self.candidates(nearest.vertex, labeled), from),
        };
        let (put, nearness) = nearest.put;
        let vertex = self.0.slot(nearest.vertex);
        let near = format!("similarity({vertex}.{property}, {to})");
        let mut beside = Vec::new();
        let mut score = near;
        if let Some(wanted) = &nearest.words {
            let (text_index, text) = self.read(wanted.index);
            let words = self.0.expr(&wanted.words);
            let words = format!("text_score({vertex}.{text}, {words})");
            let by = match wanted.by {
                Counts::Scores => "SCORE",
                Counts::Places => "RANK",
            };
            score = format!("fused({score}, {words})");
            beside.extend(text_index.map(|index| ("Text Index", index)));
            beside.push(("Fused By", by.to_owned()));
            let (of_words, of_near) = &wanted.weights;
            let weights = [("Vector Weight", of_near), ("Text Weight", of_words)];
            let weights = weights.into_iter().filter_map(|(key, weight)| {
                let weight = weight.as_ref()?;
                Some((key, self.0.expr(weight)))
            });
            beside.extend(weights);
        }
        if let Some(again) = &nearest.again {
            let (late_index, text) = self.read(again.index);
            let asked = self.0.expr(&again.to);
            score = format!("reranked({score}, {vertex}.{text}, {asked})");
            beside.extend(late_index.map(|index| ("Rerank Index", index)));
            let share = again.share.as_ref();
            beside.extend(share.map(|share| ("Rerank Weight", self.0.expr(share))));
        }
        let (told, order) = match nearness {
            Nearness::Score => (score, "DESC"),
            Nearness::Distance(Likeness::Cosine) => (format!("(1 - {score})"), "ASC"),
            Nearness::Distance(Likeness::Dot) => (format!("-{score}"), "ASC"),
            Nearness::Distance(Likeness::Euclidean) => (format!("sqrt(1 / {score} - 1)"), "ASC"),
        };
        let scan = Explained {
            index: called,
            ..scan
        };
        let scan = scan
            .tell("Order By", format!("{told} {order}"))
            .tell("Nearest", most);
        let scan = beside
            .into_iter()
            .fold(scan, |scan, (key, value)| scan.tell(key, value));
        let (found, told) = match &nearest.onward {
            None => (scan, told),
            Some(onward) => (self.onward(onward, scan), format!("linked({told})")),
        };
        self.0.hold(put, told);
        Self::beside(others, found)
    }

    /// What finds vertices that are linked to those that `scan` finds.
    fn onward(&mut self, onward: &Onward, scan: Explained) -> Explained {
        let most = self.0.expr(&onward.most);
        let pulls = onward.pulls.as_ref().map(|pulls| self.0.expr(pulls));
        let listed = onward.label.map_or(Listed::None, Listed::With);
        let found = self.found(onward.vertex, "Link Expansion", listed);
        let found = found.tell("Limit", most);
        let reach = onward.reach.map(|reach| ("Hops", reach.to_string()));
        let more = reach
            .into_iter()
            .chain(pulls.map(|pulls| ("Weights", pulls)));
        let found = more.fold(found, |found, (key, value)| found.tell(key, value));
        Explained {
            from: vec![scan],
            ..found
        }
    }

    /// What the index whose number is `id` is called, and the property that it is of.
    fn read(&self, id: IndexId) -> (Option<String>, String) {
        let index = self.0.catalog().index_of(id);
        let property = index.and_then(Index::text);
        let property = property.and_then(|property| self.0.catalog().property_name(property));
        let property = property.map_or_else(|| "?".to_owned(), ToString::to_string);
        (index.map(|index| index.name().to_string()), property)
    }

    /// What finds the vertices of `labeled`, which go into `slot`: the index, if that
    /// says which they are, or else a look at all.
    fn candidates(&mut self, slot: Slot, labeled: &Labeled) -> Explained {
        let listed = Listed::With(labeled.label);
        let is_told = compared_alone(labeled, slot).is_some();
        let kind = if is_told { "Vector Scan" } else { "Seq Scan" };
        let scan = self.found(slot, kind, listed);
        let whose = labeled.whose.iter().map(|one| self.0.expr(one));
        if !is_told {
            let scan = whose.fold(scan, Explained::filtered);
            return Explained::over("Vector Scan", [scan]);
        }
        let whose: Vec<_> = whose.collect();
        if whose.is_empty() {
            scan
        } else {
            scan.tell("Index Cond", between(&whose, " AND "))
        }
    }

    /// The index that tells `score`: the first of them, if there are more.
    fn index(&self, score: &Score) -> Option<&Index> {
        let (_, id) = score.indexes.first()?;
        self.0.catalog().index_of(*id)
    }

    /// What `score` is of.
    fn scored(&self, score: &Score) -> String {
        let text = self.index(score).and_then(Index::text);
        let text = text.and_then(|text| self.0.catalog().property_name(text));
        let text = text.map_or_else(|| "?".to_owned(), ToString::to_string);
        let [of, words] = [&score.of, &score.words].map(|expr| self.0.expr(expr));
        format!("text_score({of}.{text}, {words})")
    }

    /// `scan`, which finds what `lookup` looks for.
    fn looked(&self, scan: Explained, lookup: &Lookup) -> Explained {
        let parts = lookup.index.by().parts().map(|part| match part {
            Part::Property(property) => {
                let name = self.0.catalog().property_name(*property);
                name.map_or_else(|| "?".to_owned(), ToString::to_string)
            }
            Part::Computed(clause) => clause.term(),
        });
        let parts: Vec<_> = parts.collect();
        let ways = lookup.ways.iter().map(|way| {
            let alike = parts.iter().zip(&way.alike);
            let alike = alike.map(|(part, value)| self.0.alike(part, value));
            let next = parts.get(way.alike.len());
            let next = next.into_iter().flat_map(|part| {
                let by = way.by.iter();
                by.map(move |(op, value)| format!("({part} {op} {})", self.0.expr(value)))
            });
            let holding = way.holding.iter().filter_map(|holding| {
                let of = parts.get(usize::from(holding.part))?;
                Some(holding.test.says(of, &self.0.expr(&holding.with)))
            });
            let all: Vec<_> = alike.chain(next).chain(holding).collect();
            between(&all, " AND ")
        });
        let ways = between(&ways.collect::<Vec<_>>(), " OR ");
        let scan = Explained {
            index: lookup.index.name().map(|name| self.0.own(name)),
            ..scan
        };
        if ways.is_empty() {
            scan
        } else {
            scan.tell("Index Cond", ways)
        }
    }

    /// What `hop` does by the edges that `lookup` finds.
    fn near(&mut self, hop: &Hop, lookup: &Lookup) -> Explained {
        let scan = self.hop("Edge Index Scan", hop);
        self.looked(scan, lookup)
    }

    /// What `hop` does, which is a scan of a `kind`.
    fn hop(&mut self, kind: &'static str, hop: &Hop) -> Explained {
        let name = match &hop.taken {
            Taken::Of(label) => self.0.catalog().edge_label_name(*label),
            Taken::Fitting(_) | Taken::None => None,
        };
        let name = name.map_or_else(|| "edges".to_owned(), |name| self.0.own(name));
        let row = self.0.apart(&name);
        let (direction, end) = match hop.along {
            Along::Out => ("Forward", "to"),
            Along::In => ("Backward", "from"),
            Along::Either => ("Either", "other"),
            Along::Neither => ("Neither", "other"),
        };
        let from = self.0.held().contains_key(&hop.from);
        let scan = Explained::over(kind, None)
            .table(name)
            .tell("Direction", direction.to_owned());
        let scan = if from {
            scan.tell("Beside", self.0.slot(hop.from))
        } else {
            self.0.hold(hop.from, format!("{row}.vertex"));
            scan
        };
        if let Some(Landing::Fill(slot)) = hop.edge {
            self.0.hold(slot, row.clone());
        }
        let scan = match hop.to {
            Landing::Fill(slot) => {
                self.0.hold(slot, format!("{row}.{end}"));
                scan
            }
            Landing::Meet(slot) => scan.tell("Joined To", self.0.slot(slot)),
        };
        match &hop.reach {
            Reach::One => scan,
            Reach::Many(walks) => self.walks(scan, walks, &row),
        }
    }

    /// `scan`, of the `chosen` of the paths that come `once` to some things.
    fn chosen(
        mut scan: Explained,
        once: Once,
        (best, chosen): (&'static str, Chosen),
    ) -> Explained {
        if once != Once::Nothing {
            scan = scan.tell("Path Mode", path_mode(once).to_owned());
        }
        let many = match chosen {
            Chosen::All => return scan,
            Chosen::Paths(1) => "one".to_owned(),
            Chosen::Lengths(1) => "all".to_owned(),
            Chosen::Paths(paths) => format!("{paths} paths"),
            Chosen::Lengths(lengths) => format!("{lengths} lengths"),
        };
        scan.tell(best, many)
    }

    /// `scan`, of those of `walks`, whose edges are called `row`, that are best.
    fn measured(&mut self, scan: Explained, walks: &Walks, row: &str) -> Explained {
        match &walks.measure {
            Measure::Length => Self::chosen(scan, walks.once, ("Shortest", walks.chosen)),
            Measure::Cost(price) => {
                let scan = Self::chosen(scan, walks.once, ("Cheapest", walks.chosen));
                let held = self.0.held();
                self.0.hold(price.edge, row.to_owned());
                let cost = self.0.expr(&price.cost);
                self.0.hold_again(held);
                scan.tell("Cost", cost)
            }
        }
    }

    /// What `search` does: a scan of the edges of each part, if it has several.
    fn searched(&mut self, search: &Search) -> Explained {
        let parts = search.parts().iter().map(|part| {
            let scan = self.hop("Edge Scan", &part.hop);
            let conditions = part.conditions.iter().map(|one| self.0.expr(one));
            let conditions: Vec<_> = conditions.collect();
            if conditions.is_empty() {
                scan
            } else {
                scan.tell("Filter", conditions.join(" AND "))
            }
        });
        let mut parts: Vec<_> = parts.collect();
        if let Some(walk) = search.walk() {
            self.0.hold(walk, "path".to_owned());
        }
        let only = parts.pop_if(|_| search.parts().len() == 1);
        let scan = only.unwrap_or_else(|| Explained::over("Path Scan", parts));
        Self::chosen(scan, search.once(), ("Shortest", search.chosen()))
    }

    /// `scan`, of `walks` along edges that go by `row`.
    fn walks(&mut self, scan: Explained, walks: &Walks, row: &str) -> Explained {
        if let Some(slot) = walks.walk {
            self.0.hold(slot, format!("{row}.path"));
        }
        let most = walks.most.map(|most| most.to_string()).unwrap_or_default();
        let scan = scan.tell("Edges", format!("{}..{most}", walks.least));
        let scan = self.measured(scan, walks, row);
        let held = self.0.held();
        let mut conditions = Vec::new();
        for asked in &walks.asked {
            let near = asked.near.map(|slot| (slot, "near"));
            let far = asked.far.map(|slot| (slot, "far"));
            for (slot, end) in near.into_iter().chain(far) {
                self.0.hold(slot, format!("{row}.{end}"));
            }
            self.0.hold(asked.edge, row.to_owned());
            conditions.extend(asked.conditions.iter().map(|one| self.0.expr(one)));
        }
        self.0.hold_again(held);
        if conditions.is_empty() {
            scan
        } else {
            scan.tell("Edge Filter", conditions.join(" AND "))
        }
    }

    /// The first few rows of what comes of `from`, as `leading` has it.
    fn leading(&mut self, from: Option<Explained>, leading: &Leading) -> Explained {
        let steps = leading.steps.iter();
        let rows = steps.fold(from, |from, step| self.step(from, step));
        let keys: Vec<_> = leading.by.iter().map(|key| self.0.key(key)).collect();
        let sort = Explained::over("Incremental Sort", rows).tell("Sort Key", keys);
        Explained::over("Limit", [sort]).tell("Limit", leading.most.to_string())
    }

    /// `from`, each row with those that `beside` finds, or as it is `unmatched`.
    fn joined(
        &mut self,
        from: Option<Explained>,
        (beside, unmatched): (&Beside, Unmatched),
    ) -> Explained {
        let within = self.steps(&beside.steps);
        let on = beside.on.iter().map(|places| {
            let [here, there] = places.map(|slot| self.0.slot(slot));
            format!("({here} = {there})")
        });
        let on: Vec<_> = on.collect();
        let (kind, on) = match (beside.around, on.as_slice()) {
            // They go by the number of the row that they were found for.
            (Around::Marked(_), _) | (_, []) => ("Nested Loop", None),
            (Around::Nothing, [one]) => ("Hash Join", Some(one.clone())),
            (Around::Nothing, all) => ("Hash Join", Some(format!("({})", all.join(" AND ")))),
        };
        let mut within = Some(within);
        for step in &beside.then {
            within = self.step(within, step);
        }
        let join = Explained::over(kind, from.into_iter().chain(within));
        let join = join.tell("Join Type", join_type(unmatched));
        match on {
            Some(on) => join.tell("Hash Cond", on),
            None => join,
        }
    }

    /// The rows that `fixpoint` makes of rows.
    fn fixpoint(&mut self, fixpoint: &Fixpoint) -> Explained {
        let first = self.steps(&fixpoint.first);
        self.0.hold(fixpoint.newest, NEWEST.to_owned());
        let step = self.steps(&fixpoint.step);
        for (name, places) in &fixpoint.columns {
            for slot in places {
                self.0.hold(*slot, name.clone());
            }
        }
        let kind = match fixpoint.kept {
            Grown::Every | Grown::Distinct => "Recursive Union",
            Grown::Last(_) => "Loop",
        };
        Explained::over(kind, [first, step])
    }

    /// The groups of the rows of `from` that are alike `by` something, and what
    /// is made of each.
    fn fold(
        &mut self,
        from: Option<Explained>,
        (by, sets): (&[Expr], Option<&Sets>),
        (folds, times): (&[(Slot, Fold)], Slot),
    ) -> Explained {
        let keys: Vec<_> = by.iter().map(|key| self.0.expr(key)).collect();
        for (slot, fold) in folds {
            self.0.hold(*slot, self.0.fold(fold));
        }
        self.0.hold(times, "count(*)".to_owned());
        let groups = Explained::over("Aggregate", from);
        let Some(sets) = sets else {
            return if keys.is_empty() {
                groups
            } else {
                Explained {
                    kind: "HashAggregate",
                    ..groups
                }
                .tell("Group Key", keys)
            };
        };
        for (slot, key) in sets.keys.iter().zip(&keys) {
            self.0.hold(*slot, key.clone());
        }
        let each = sets.each.iter().map(|places| {
            let keys = places.iter().filter_map(|place| keys.get(*place).cloned());
            format!("({})", keys.collect::<Vec<_>>().join(", "))
        });
        Explained {
            kind: "MixedAggregate",
            ..groups
        }
        .tell("Grouping Sets", each.collect::<Vec<_>>())
    }

    /// The rows of `from`, each with what `window` makes of those around it.
    fn window(&mut self, from: Option<Explained>, window: &Window) -> Explained {
        let made = Explained::over("WindowAgg", from);
        let by: Vec<_> = window.by.iter().map(|key| self.0.expr(key)).collect();
        let order: Vec<_> = window.order.iter().map(|key| self.0.key(key)).collect();
        for (slot, one) in &window.made {
            self.0.hold(*slot, self.0.made(one));
        }
        let made = match by.as_slice() {
            [] => made,
            _ => made.tell("Partition Key", by),
        };
        let made = match order.as_slice() {
            [] => made,
            _ => made.tell("Sort Key", order),
        };
        match &window.first {
            Some(first) => made.tell(
                "Run Condition",
                format!("(rank <= {})", self.0.expr(&first.most)),
            ),
            None => made,
        }
    }

    /// The change `change` of what is in the rows of `from`.
    fn change(&mut self, from: Option<Explained>, change: &Change) -> Option<Explained> {
        let (kind, of) = match change {
            Change::Mint(all) => {
                for (slot, _) in all {
                    self.0.hold(*slot, "drawn".to_owned());
                }
                return from;
            }
            Change::React(made) => {
                self.0.hold(made.asked, "proposed".to_owned());
                self.0.hold(made.kept, "excluded".to_owned());
                return from;
            }
            Change::Node { .. } | Change::Edge { .. } => ("Insert", self.made(change)),
            Change::Rewrite(all) => {
                let slots = all.iter().map(|(slot, _)| *slot);
                ("Update", self.written(slots))
            }
            Change::Delete(all) => {
                let slots = all.iter().map(|(slot, _)| *slot);
                ("Delete", self.written(slots))
            }
            Change::Join(nodes, _) => ("Merge Nodes", self.written(nodes.iter().copied())),
            Change::Close(path) => {
                let check = Explained::over("Result", from);
                return Some(
                    check.tell("Refused If", format!("{} IS NOT NULL", self.0.slot(*path))),
                );
            }
        };
        // Something is taken off what goes, or is written in parts.
        let is_part = |before: &Explained| before.kind == "Update";
        Some(match from {
            Some(update) if is_part(&update) => Explained {
                kind,
                told: Vec::new(),
                ..update
            },
            from => Explained::over(kind, from).table(of),
        })
    }

    /// The table of what `change` makes, whose place holds that from now on.
    fn made(&mut self, change: &Change) -> String {
        let catalog = self.0.catalog();
        let (slot, names) = match change {
            Change::Node { slot, labels, .. } => {
                let names = labels
                    .iter()
                    .filter_map(|label| catalog.node_label_name(*label));
                (
                    *slot,
                    names.map(|name| self.0.own(name)).collect::<Vec<_>>(),
                )
            }
            Change::Edge { slot, label, .. } => {
                let name = catalog.edge_label_name(*label);
                (
                    *slot,
                    name.map(|name| self.0.own(name)).into_iter().collect(),
                )
            }
            Change::Mint(_)
            | Change::React(_)
            | Change::Rewrite(_)
            | Change::Delete(_)
            | Change::Join(..)
            | Change::Close(_) => return String::new(),
        };
        let name = if names.is_empty() {
            "vertices".to_owned()
        } else {
            names.join(", ")
        };
        self.0.hold(slot, name.clone());
        name
    }

    /// What `slots` hold, each once.
    fn written(&self, slots: impl Iterator<Item = Slot>) -> String {
        let mut names: Vec<_> = slots.map(|slot| self.0.slot(slot)).collect();
        names.dedup();
        names.join(", ")
    }

    /// What `merge` makes of the rows of `from` that `branch` finds nothing for.
    fn merge(&mut self, from: Option<Explained>, branch: &Branch, merge: &Merge) -> Explained {
        let found = self.steps(&branch.steps);
        let made: Vec<_> = merge
            .new
            .iter()
            .map(|(_, change)| self.made(change))
            .collect();
        let made =
            Explained::over("Insert", from.into_iter().chain([found])).table(made.join(", "));
        match &merge.apart {
            Apart::Whole { .. } => made.tell("Conflict Resolution", "SAME".to_owned()),
            Apart::Keys(_, Met::Dropped) => made.tell("Conflict Resolution", "NOTHING".to_owned()),
            Apart::Keys(_, Met::Written(..)) => {
                made.tell("Conflict Resolution", "UPDATE".to_owned())
            }
        }
    }
}

/// `all`, with `word` between if they are several.
fn between(all: &[String], word: &str) -> String {
    match all {
        [one] => one.clone(),
        [] => String::new(),
        all => format!("({})", all.join(word)),
    }
}

/// What a join is where nothing is found for a row, and that is `unmatched`.
fn join_type(unmatched: Unmatched) -> String {
    let kind = match unmatched {
        Unmatched::Kept => "Left",
        Unmatched::Dropped => "Inner",
    };
    kind.to_owned()
}

/// What a query does that finds nothing.
fn nothing() -> Explained {
    Explained::over("Result", None)
}

/// What GQL calls a path that comes to nothing twice but as `once` lets it.
const fn path_mode(once: Once) -> &'static str {
    match once {
        Once::Nothing => "WALK",
        Once::Edges => "TRAIL",
        Once::Vertices(PathEnds::Apart) => "ACYCLIC",
        Once::Vertices(PathEnds::MayMeet) => "SIMPLE",
    }
}
