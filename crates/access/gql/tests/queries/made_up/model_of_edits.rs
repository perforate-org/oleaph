//! A plain model of the edits that are made up.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};

use oleaph_gql::Fault;

use super::model::Drawing;
use super::{EDGE_LABELS, NODE_LABELS};

/// What an edit begins with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// Each node `a`.
    Nodes,
    /// Each edge `e`, from `a` to `b`.
    Edges,
    /// Each node `a`, and each edge `e` that leaves it, to `b`, if any does.
    Maybe,
}

/// A variable for a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum At {
    A,
    B,
    /// The last node that was added.
    New,
}

/// What an `x` is set to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Worth {
    Null,
    Number(i64),
    /// The `x` of a node and so much more.
    More(At, i64),
}

/// One clause of an edit.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Clause {
    /// A node of a label, whose `id` is 100.
    Node(&'static str, Worth),
    /// An edge of a label, with an `x`.
    Edge(At, &'static str, At, Worth),
    /// The `x` of `e`.
    Weigh(Worth),
    /// The `x` of one node, and that of another if it says so.
    Set(At, Worth, Option<(At, Worth)>),
    /// `x` and nothing else.
    Whole(At, Worth),
    /// The node that matches, or one more: of a label, whose `id` is 100, and
    /// which an edge leads to if it says so.
    Merge {
        from: Option<(At, &'static str)>,
        label: &'static str,
        x: Worth,
        /// The `x` of a node after it was made, and after it was matched.
        made: Option<(At, Worth)>,
        met: Option<(At, Worth)>,
    },
    /// The edge that matches, or one more; its `x` says nothing if NULL.
    Tie(At, &'static str, At, Worth),
    Label(At, &'static str),
    Unlabel(At, &'static str),
    Detach(At),
    Delete(At),
    Unlink,
    /// The first node is the second one too, and has others for its edges.
    Join(At, At),
    /// Only the rows in which the `x` of a node is less.
    Filter(At, i64),
}

/// An edit, whose clauses only name what those before them bind.
#[derive(Debug, Clone)]
pub(crate) struct Edit {
    pub found: Found,
    pub least: Option<i64>,
    pub clauses: Vec<Clause>,
}

impl Display for At {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::A => "a",
            Self::B => "b",
            Self::New => "c",
        })
    }
}

impl Display for Worth {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("NULL"),
            Self::Number(number) => write!(f, "{number}"),
            Self::More(at, more) => write!(f, "{at}.x + {more}"),
        }
    }
}

impl Display for Clause {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(label, x) => write!(f, "INSERT (c:{label} {{id: 100, x: {x}}})"),
            Self::Edge(from, label, to, Worth::Null) => {
                write!(f, "INSERT ({from})-[:{label}]->({to})")
            }
            Self::Edge(from, label, to, x) => {
                write!(f, "INSERT ({from})-[:{label} {{x: {x}}}]->({to})")
            }
            Self::Weigh(x) => write!(f, "SET e.x = {x}"),
            Self::Set(at, x, None) => write!(f, "SET {at}.x = {x}"),
            Self::Set(at, x, Some((other, y))) => {
                write!(f, "SET {at}.x = {x}, {other}.x = {y}")
            }
            Self::Whole(at, x) => write!(f, "SET {at} = {{x: {x}}}"),
            Self::Merge {
                from,
                label,
                x,
                made,
                met,
            } => {
                f.write_str("MERGE ")?;
                if let Some((from, of)) = from {
                    write!(f, "({from})-[:{of}]->")?;
                }
                write!(f, "(c:{label} {{id: 100, x: {x}}})")?;
                let writes = [made.map(|on| ("CREATE", on)), met.map(|on| ("MATCH", on))];
                writes
                    .into_iter()
                    .flatten()
                    .try_for_each(|(when, (at, to))| write!(f, " ON {when} SET {at}.x = {to}"))
            }
            Self::Tie(from, label, to, Worth::Null) => {
                write!(f, "MERGE ({from})-[:{label}]->({to})")
            }
            Self::Tie(from, label, to, x) => {
                write!(f, "MERGE ({from})-[:{label} {{x: {x}}}]->({to})")
            }
            Self::Label(at, label) => write!(f, "SET {at}:{label}"),
            Self::Unlabel(at, label) => write!(f, "REMOVE {at}:{label}"),
            Self::Detach(at) => write!(f, "DETACH DELETE {at}"),
            Self::Delete(at) => write!(f, "NODETACH DELETE {at}"),
            Self::Unlink => f.write_str("DELETE e"),
            Self::Join(keep, other) => write!(f, "CALL merge_nodes({keep}, {other})"),
            Self::Filter(at, most) => write!(f, "FILTER {at}.x < {most}"),
        }
    }
}

impl Edit {
    /// It as GQL.
    pub(crate) fn text(&self) -> String {
        let found = match self.found {
            Found::Nodes => "MATCH (a)",
            Found::Edges => "MATCH (a)-[e]->(b)",
            Found::Maybe => "MATCH (a) OPTIONAL MATCH (a)-[e]->(b)",
        };
        let least = self.least.map(|least| format!("FILTER a.x >= {least}"));
        let clauses = self.clauses.iter().map(ToString::to_string);
        let parts: Vec<_> = std::iter::once(found.to_owned())
            .chain(least)
            .chain(clauses)
            .collect();
        parts.join(" ")
    }

    /// Whether each clause names only what is bound by then, and new nodes
    /// come once: GQL binds a variable once.
    pub(crate) fn is_sound(&self) -> bool {
        let mut bound = vec![At::A];
        if self.found != Found::Nodes {
            bound.push(At::B);
        }
        self.clauses.iter().all(|clause| {
            let (named, is_new) = clause.names();
            let is_fine = named.iter().all(|at| bound.contains(at))
                && !(is_new && bound.contains(&At::New))
                && !(matches!(clause, Clause::Unlink | Clause::Weigh(_))
                    && self.found == Found::Nodes);
            bound.extend(is_new.then_some(At::New));
            is_fine
        })
    }
}

impl Clause {
    const fn deletes(&self) -> bool {
        matches!(self, Self::Detach(_) | Self::Delete(_) | Self::Unlink)
    }

    /// The variables it reads, and whether it binds a new one.
    fn names(&self) -> (Vec<At>, bool) {
        let of = |worth: &Worth| match worth {
            Worth::More(at, _) => Some(*at),
            Worth::Null | Worth::Number(_) => None,
        };
        match self {
            Self::Node(_, x) => (of(x).into_iter().collect(), true),
            Self::Merge {
                from, x, made, met, ..
            } => {
                let writes = [made, met].into_iter().flatten();
                let named = writes.flat_map(|(at, to)| [Some(*at), of(to)]);
                let named = named.flatten().filter(|at| *at != At::New);
                let from = from.map(|(from, _)| from);
                (from.into_iter().chain(of(x)).chain(named).collect(), true)
            }
            Self::Edge(from, _, to, x) | Self::Tie(from, _, to, x) => {
                ([*from, *to].into_iter().chain(of(x)).collect(), false)
            }
            Self::Weigh(x) => (of(x).into_iter().collect(), false),
            Self::Set(at, x, more) => {
                let mut named = vec![*at];
                named.extend(of(x));
                if let Some((other, y)) = more {
                    named.push(*other);
                    named.extend(of(y));
                }
                (named, false)
            }
            Self::Whole(at, x) => (std::iter::once(*at).chain(of(x)).collect(), false),
            Self::Label(at, _)
            | Self::Unlabel(at, _)
            | Self::Detach(at)
            | Self::Delete(at)
            | Self::Filter(at, _) => (vec![*at], false),
            Self::Join(keep, other) => (vec![*keep, *other], false),
            Self::Unlink => (Vec::new(), false),
        }
    }
}

/// A node of the model: its labels, its `id` and its `x`.
type Spot = (BTreeSet<&'static str>, Option<i64>, Option<i64>);

/// An edge of the model: its ends, its label between them, and its `x`.
type Line = (usize, &'static str, usize, Option<i64>);

/// The graph of the model: nodes and edges, but for those that are gone.
#[derive(Debug, Clone)]
pub(crate) struct Model {
    spots: Vec<Option<Spot>>,
    lines: Vec<Option<Line>>,
    comes_to: ComesTo,
}

/// How many graphs an edit may leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComesTo {
    One,
    /// Of what two nodes that go into one have, either stays.
    OneOfSeveral,
}

/// A row of the model: what each variable is.
#[derive(Debug, Clone, Copy, Default)]
struct Bound {
    a: Option<usize>,
    b: Option<usize>,
    new: Option<usize>,
    line: Option<usize>,
}

impl Bound {
    const fn at(&self, at: At) -> Option<usize> {
        match at {
            At::A => self.a,
            At::B => self.b,
            At::New => self.new,
        }
    }
}

impl Model {
    pub(crate) fn of(drawing: &Drawing) -> Self {
        let spots = drawing.spots.iter().zip(0_i64..);
        let lines = drawing.lines.iter().copied();
        let lines = lines.map(|(from, label, to)| Some((from, label, to, None)));
        Self {
            spots: spots
                .map(|(spot, id)| Some((spot.labels.clone(), Some(id), spot.x)))
                .collect(),
            lines: lines.collect(),
            comes_to: ComesTo::One,
        }
    }

    /// Whether the model says all there is to say of the edits it had.
    pub(crate) const fn comes_to(&self) -> ComesTo {
        self.comes_to
    }

    /// The `x` of the node `at`, nothing for no node.
    fn x(&self, at: Option<usize>) -> Result<Option<i64>, Fault> {
        match at {
            None => Ok(None),
            Some(spot) => Ok(self.spots[spot].as_ref().ok_or(Fault::Gone)?.2),
        }
    }

    fn worth(&self, row: &Bound, worth: Worth) -> Result<Option<i64>, Fault> {
        match worth {
            Worth::Null => Ok(None),
            Worth::Number(number) => Ok(Some(number)),
            Worth::More(at, more) => Ok(self.x(row.at(at))?.map(|x| x + more)),
        }
    }

    /// The rows that `edit` begins with.
    fn found(&self, edit: &Edit) -> Vec<Bound> {
        let mut rows = Vec::new();
        for (a, spot) in self.spots.iter().enumerate() {
            let Some((_, _, x)) = spot else {
                continue;
            };
            if edit.least.is_some_and(|least| x.is_none_or(|x| x < least)) {
                continue;
            }
            let alone = Bound {
                a: Some(a),
                ..Bound::default()
            };
            let lines = self.lines.iter().enumerate();
            let leaving = lines.filter_map(|(line, ends)| Some((line, (*ends)?)));
            let leaving = leaving.filter(|(_, (from, ..))| *from == a);
            let ends = leaving.map(|(line, (_, _, to, _))| Bound {
                b: Some(to),
                line: Some(line),
                ..alone
            });
            let ends: Vec<_> = ends.collect();
            match edit.found {
                Found::Nodes => rows.push(alone),
                Found::Maybe if ends.is_empty() => rows.push(alone),
                Found::Edges | Found::Maybe => rows.extend(ends),
            }
        }
        rows
    }

    /// Takes the graph through `edit`: how many rows are left, or why it
    /// stopped half way.
    pub(crate) fn edit(&mut self, edit: &Edit) -> Result<usize, Fault> {
        let mut rows = self.found(edit);
        // Deletions one after another are one.
        for together in edit
            .clauses
            .chunk_by(|one, next| one.deletes() && next.deletes())
        {
            if together[0].deletes() {
                self.delete(together, &rows)?;
            } else {
                rows = self.step(&together[0], rows)?;
            }
        }
        Ok(rows.len())
    }

    /// Takes the graph and `rows` through `clause`, which deletes nothing.
    fn step(&mut self, clause: &Clause, rows: Vec<Bound>) -> Result<Vec<Bound>, Fault> {
        match clause {
            Clause::Node(label, x) => return self.add(label, *x, rows),
            Clause::Edge(from, label, to, x) => {
                for row in &rows {
                    let from = self.end(row.at(*from))?;
                    let to = self.end(row.at(*to))?;
                    self.lines
                        .push(Some((from, label, to, self.worth(row, *x)?)));
                }
            }
            Clause::Merge {
                from,
                label,
                x,
                made,
                met,
            } => return self.merge((*from, label, *x), [*made, *met], &rows),
            Clause::Tie(from, label, to, x) => return self.tie((*from, label, *to), *x, &rows),
            Clause::Weigh(x) => self.weigh(&rows, *x)?,
            Clause::Set(at, x, more) => {
                let all: Vec<_> = std::iter::once((*at, *x)).chain(*more).collect();
                let _spots = self.write(&rows, &all)?;
            }
            Clause::Whole(at, x) => {
                for spot in self.write(&rows, &[(*at, *x)])? {
                    self.spot(spot)?.1 = None;
                }
            }
            Clause::Label(at, label) => {
                for spot in rows.iter().filter_map(|row| row.at(*at)) {
                    let _new = self.spot(spot)?.0.insert(label);
                }
            }
            Clause::Unlabel(at, label) => {
                for spot in rows.iter().filter_map(|row| row.at(*at)) {
                    let _was = self.spot(spot)?.0.remove(label);
                }
            }
            Clause::Join(keep, other) => self.join(&rows, [*keep, *other])?,
            Clause::Filter(at, most) => {
                let x = rows.iter().map(|row| self.x(row.at(*at)));
                let x = x.collect::<Result<Vec<_>, _>>()?;
                let kept = rows.into_iter().zip(x);
                let kept = kept.filter(|(_, held)| held.is_some_and(|held| held < *most));
                return Ok(kept.map(|(row, _)| row).collect());
            }
            Clause::Detach(_) | Clause::Delete(_) | Clause::Unlink => {}
        }
        Ok(rows)
    }

    /// The node `spot`, unless it is gone.
    fn spot(&mut self, spot: usize) -> Result<&mut Spot, Fault> {
        self.spots[spot].as_mut().ok_or(Fault::Gone)
    }

    /// The node `at` as the end of an edge.
    fn end(&mut self, at: Option<usize>) -> Result<usize, Fault> {
        let spot = at.ok_or(Fault::NoEnd)?;
        self.spot(spot).map(|_| spot)
    }

    /// Adds a node for each of `rows`.
    fn add(
        &mut self,
        label: &'static str,
        x: Worth,
        mut rows: Vec<Bound>,
    ) -> Result<Vec<Bound>, Fault> {
        for row in &mut rows {
            let x = self.worth(row, x)?;
            row.new = Some(self.spots.len());
            self.spots
                .push(Some((BTreeSet::from([label]), Some(100), x)));
        }
        Ok(rows)
    }

    /// Each of `rows` with each node that matches, or with one more; those
    /// that want the same one more share it.
    fn merge(
        &mut self,
        (from, label, x): (Option<(At, &'static str)>, &'static str, Worth),
        [made, met]: [Option<(At, Worth)>; 2],
        rows: &[Bound],
    ) -> Result<Vec<Bound>, Fault> {
        let mut matched = Vec::new();
        let mut others = Vec::new();
        for row in rows {
            let x = self.worth(row, x)?.ok_or(Fault::NoMatch)?;
            let fits =
                |spot: &Spot| spot.0.contains(label) && (spot.1, spot.2) == (Some(100), Some(x));
            let is_fit = |spot: &usize| self.spots[*spot].as_ref().is_some_and(fits);
            let found: Vec<_> = if let Some((from, of)) = from {
                let lines = self.lines.iter().flatten();
                let lines = lines.filter(|line| Some(line.0) == row.at(from) && line.1 == of);
                lines.map(|line| line.2).filter(is_fit).collect()
            } else {
                (0..self.spots.len()).filter(is_fit).collect()
            };
            if found.is_empty() {
                others.push((*row, (from.map(|(from, _)| row.at(from)), x)));
            }
            matched.extend(found.into_iter().map(|spot| Bound {
                new: Some(spot),
                ..*row
            }));
        }
        let mut shared = BTreeMap::new();
        let mut created = Vec::new();
        for (row, key) in others {
            let next = self.spots.len();
            let new = *shared.entry(key).or_insert(next);
            created.push(Bound {
                new: Some(new),
                ..row
            });
            if new != next {
                continue;
            }
            let spot = (BTreeSet::from([label]), Some(100), Some(key.1));
            self.spots.push(Some(spot));
            if let Some((from, of)) = from {
                let from = self.end(row.at(from))?;
                self.lines.push(Some((from, of, next, None)));
            }
        }
        let mut all = Vec::new();
        for (of, written) in [(&created, made), (&matched, met)] {
            let writes = written.into_iter();
            all.extend(writes.flat_map(|write| of.iter().map(move |row| (*row, write))));
        }
        let _spots = self.write_each(&all)?;
        Ok(matched.into_iter().chain(created).collect())
    }

    /// Each of `rows` once for each edge that matches, or once with one more;
    /// those that want the same one more share it.
    fn tie(
        &mut self,
        (from, label, to): (At, &'static str, At),
        x: Worth,
        rows: &[Bound],
    ) -> Result<Vec<Bound>, Fault> {
        let is_any = matches!(x, Worth::Null);
        let mut left = Vec::new();
        let mut wanted = BTreeSet::new();
        for row in rows {
            let x = self.worth(row, x)?;
            if x.is_none() && !is_any {
                return Err(Fault::NoMatch);
            }
            let ends = [from, to].map(|at| row.at(at));
            let lines = self.lines.iter().flatten();
            let found = lines.filter(|line| {
                [Some(line.0), Some(line.2)] == ends && line.1 == label && (is_any || line.3 == x)
            });
            let found = found.count();
            if found == 0 {
                let _new = wanted.insert((ends, x));
            }
            left.extend(vec![*row; found.max(1)]);
        }
        for ([start, end], worth) in wanted {
            let (start, end) = (self.end(start)?, self.end(end)?);
            self.lines.push(Some((start, label, end, worth)));
        }
        Ok(left)
    }

    /// Takes away what `rows` have where `clauses` say.
    fn delete(&mut self, clauses: &[Clause], rows: &[Bound]) -> Result<(), Fault> {
        let mut gone = BTreeSet::new();
        let mut detached = BTreeSet::new();
        for (clause, row) in clauses
            .iter()
            .flat_map(|clause| rows.iter().map(move |row| (clause, row)))
        {
            if let Clause::Detach(at) = clause {
                detached.extend(row.at(*at));
            } else if let Clause::Delete(at) = clause {
                gone.extend(row.at(*at));
            } else if let Some(line) = row.line {
                self.lines[line] = None;
            }
        }
        for line in &mut self.lines {
            if line
                .is_some_and(|(from, _, to, _)| [from, to].iter().any(|at| detached.contains(at)))
            {
                *line = None;
            }
        }
        let mut left = self.lines.iter().flatten();
        if left.any(|(from, _, to, _)| gone.contains(from) || gone.contains(to)) {
            return Err(Fault::HasEdges);
        }
        for spot in gone.union(&detached) {
            self.spots[*spot] = None;
        }
        Ok(())
    }

    /// Makes one node of all those that `rows` have together in these places.
    fn join(&mut self, rows: &[Bound], places: [At; 2]) -> Result<(), Fault> {
        let mut group: Vec<_> = (0..self.spots.len()).collect();
        let mut leaving = BTreeSet::new();
        for row in rows {
            let ends = places.map(|at| row.at(at));
            for spot in ends.into_iter().flatten() {
                let _spot = self.spot(spot)?;
            }
            let [Some(keep), Some(other)] = ends else {
                continue;
            };
            if keep != other {
                let _new = leaving.insert(other);
                let (into, from) = (group[keep], group[other]);
                let others = group.iter_mut().filter(|of| **of == from);
                others.for_each(|of| *of = into);
            }
        }
        let mut into: Vec<_> = (0..self.spots.len()).collect();
        for other in &leaving {
            let kept = (0..group.len()).filter(|one| group[*one] == group[*other]);
            let kept: Vec<_> = kept.filter(|one| !leaving.contains(one)).collect();
            into[*other] = match kept[..] {
                [] => return Err(Fault::NoneKept),
                [keep] => keep,
                _ => return Err(Fault::ManyKept),
            };
        }
        self.choose(&leaving, &into)?;
        for other in leaving {
            let (labels, id, x) = self.spots[other].take().ok_or(Fault::Gone)?;
            let keep = self.spot(into[other])?;
            keep.0.extend(labels);
            keep.1 = keep.1.or(id);
            keep.2 = keep.2.or(x);
        }
        let mut moved = Vec::new();
        for line in &mut self.lines {
            let is_moved = |(from, _, to, _): &mut Line| into[*from] != *from || into[*to] != *to;
            if let Some((from, label, to, x)) = line.take_if(is_moved) {
                let (start, end) = (into[from], into[to]);
                moved.extend((start != end || from == to).then_some((start, label, end, x)));
            }
        }
        self.lines.extend(moved.into_iter().map(Some));
        Ok(())
    }

    /// Notes whether one that some of `leaving` go `into` lacks what two of
    /// them have, each its own.
    fn choose(&mut self, leaving: &BTreeSet<usize>, into: &[usize]) -> Result<(), Fault> {
        let mut heirs: BTreeMap<usize, [BTreeSet<i64>; 2]> = BTreeMap::new();
        for other in leaving {
            let (_, id, x) = self.spots[*other].as_ref().ok_or(Fault::Gone)?;
            let given = heirs.entry(into[*other]).or_default();
            given[0].extend(*id);
            given[1].extend(*x);
        }
        for (keep, given) in heirs {
            let (_, id, x) = self.spot(keep)?;
            let has = [*id, *x];
            if has
                .iter()
                .zip(given)
                .any(|(has, given)| has.is_none() && given.len() > 1)
            {
                self.comes_to = ComesTo::OneOfSeveral;
            }
        }
        Ok(())
    }

    /// Writes the `x` of the edges of `rows`, all worked out before any is
    /// written. What no edge is to have is not worked out.
    fn weigh(&mut self, rows: &[Bound], x: Worth) -> Result<(), Fault> {
        let mut written = BTreeMap::new();
        for (row, line) in rows.iter().filter_map(|row| Some((row, row.line?))) {
            let x = self.worth(row, x)?;
            if *written.entry(line).or_insert(x) != x {
                return Err(Fault::Clash);
            }
        }
        for (line, worth) in written {
            self.lines[line].as_mut().ok_or(Fault::Gone)?.3 = worth;
        }
        Ok(())
    }

    /// Writes the `x` of nodes, all worked out before any is written: which
    /// nodes. What no node is to have is not worked out.
    fn write(&mut self, rows: &[Bound], all: &[(At, Worth)]) -> Result<Vec<usize>, Fault> {
        let each = rows
            .iter()
            .flat_map(|row| all.iter().map(move |write| (*row, *write)));
        self.write_each(&each.collect::<Vec<_>>())
    }

    /// The same, each beside the row it is for.
    fn write_each(&mut self, all: &[(Bound, (At, Worth))]) -> Result<Vec<usize>, Fault> {
        let mut written = BTreeMap::new();
        for (row, (at, x)) in all {
            let Some(spot) = row.at(*at) else {
                continue;
            };
            let x = self.worth(row, *x)?;
            if *written.entry(spot).or_insert(x) != x {
                return Err(Fault::Clash);
            }
        }
        for (spot, x) in &written {
            self.spot(*spot)?.2 = *x;
        }
        Ok(written.into_keys().collect())
    }

    /// What there is to see of it: a row for each node and for each edge, by
    /// what its nodes are.
    pub(crate) fn seen(&self) -> [Vec<Vec<Option<i64>>>; 2] {
        let node = |spot: &Spot| {
            let carries = NODE_LABELS.map(|label| Some(i64::from(spot.0.contains(label))));
            [spot.1, spot.2].into_iter().chain(carries).collect()
        };
        let mut nodes: Vec<Vec<_>> = self.spots.iter().flatten().map(node).collect();
        let lines = self.lines.iter().flatten();
        let mut edges: Vec<Vec<_>> = lines
            .map(|(from, label, to, x)| {
                let [from, to] = [from, to].map(|end| self.spots[*end].as_ref().unwrap());
                let label = i64::from(*label == EDGE_LABELS[0]);
                vec![from.1, from.2, Some(label), *x, to.1, to.2]
            })
            .collect();
        nodes.sort();
        edges.sort();
        [nodes, edges]
    }
}
