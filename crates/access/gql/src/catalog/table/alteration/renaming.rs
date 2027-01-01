//! What is declared, by another name.
//!
//! All but the names goes by numbers, which stay: rows, what they name others
//! by, and indexes do not change with what they are called. A column is one of
//! many of its name, in tables and out of them, and the number is of that name:
//! so what rows have in it goes where the other name says ([`Moving`]).

use leaph_sql::schema::recalled as recalled_in;
use oleaph_data::PropertyId;

use super::Moving;
use crate::catalog::Catalog;
use crate::catalog::index::{IndexId, Indexes};
use crate::catalog::name::{Name, PUBLIC};
use crate::catalog::numbers::is_given;
use crate::catalog::permit::Selected;
use crate::catalog::permit::recalled::Recall;
use crate::catalog::source::Clause;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::constraint::key::Key;
use crate::catalog::table::rows::Owner;
use crate::catalog::table::view::recalling;
use crate::catalog::table::{Column, Rows, Table, Tables, Teller, Undeclared, alteration};
use crate::catalog::table::{column::Under, domain::Domain};

/// Whoever says a clause of some rows again, by what a catalog knows.
pub(crate) trait Restate: Fn(&Catalog, Rows, &Clause) -> Option<Clause> {}

impl<F: Fn(&Catalog, Rows, &Clause) -> Option<Clause>> Restate for F {}

/// Whoever says by what a catalog has how a column, of its name there, goes by the
/// domain of a name.
pub(crate) trait Confine: Fn(&Catalog, &Name, PropertyId) -> Option<Under> {}

impl<F: Fn(&Catalog, &Name, PropertyId) -> Option<Under>> Confine for F {}

/// The next catalog after `held`, in which `subject` is called `now`, where
/// `restate` says a clause of some rows again, and `confine` how a column goes by its
/// domain.
///
/// # Errors
///
/// When something is called `now`, or `subject` is not there, as for what else
/// is done to it. [`Undeclared::Viewed`] and [`Undeclared::Referred`] when a
/// view or a condition names it, and [`Undeclared::Busy`].
pub(crate) fn renamed(
    held: &Catalog,
    (subject, now): (&Subject, &Name),
    restate: impl Restate,
    confine: impl Confine,
) -> Result<Catalog, Undeclared> {
    match subject {
        Subject::Table(rows) => {
            let next = table(held, *rows, now)?;
            // One may name the columns by the table as well.
            let _said = restated(&next, |of, _| of == *rows, restate)?;
            Ok(next)
        }
        Subject::Column(rows, property) => column(held, ((*rows, *property), now), restate),
        Subject::Rule(rows, name) => rule(held, (*rows, name), now),
        Subject::Index(id) => index(held, *id, now),
        Subject::Sequence(name) => {
            is_free(held, now, subject)?;
            let subjects = [subject, &Subject::Sequence(now.clone())];
            let next = held.retold(subjects);
            next.turned(|tables| tables.recounted(name, now), as_they_are)
        }
        Subject::View(name) => {
            let there = held.view(name);
            let (name, _) = there.ok_or_else(|| Undeclared::NoView(name.clone()))?;
            is_free(held, now, subject)?;
            held.is_unread(name, None)?;
            Ok(held.reshown([name, now]))
        }
        Subject::Type(name) => retitled(held, name, now, confine),
        Subject::Schema(name) => held.rehoused(name, now),
        Subject::Function(callee) => Ok(recalling(held, callee, now)),
    }
}

/// What is called otherwise once `subject` of `held` is in the schema called `to`,
/// and how: a table goes with its indexes and the sequences of its columns.
///
/// # Errors
///
/// [`Undeclared::NoSchema`], [`Undeclared::Unnamed`] when a name would be too long,
/// and [`Undeclared::Numbering`] for a sequence that goes with a column.
pub(crate) fn resettled(
    held: &Catalog,
    subject: &Subject,
    to: &Name,
) -> Result<Vec<(Subject, Name)>, Undeclared> {
    let to = match held.schema(to) {
        Some(called) => called,
        None if to.as_str() == PUBLIC => to,
        None => return Err(Undeclared::NoSchema(to.clone())),
    };
    let whose = |name: &Name| {
        let sequence = held.sequence(name.as_str())?;
        let columns = held.each_table().flat_map(|(rows, table)| {
            let columns = table.columns().iter();
            columns.map(move |column| (rows, column.property()))
        });
        let mut owners =
            columns.filter(|(rows, property)| held.sequence_of(*rows, *property) == Some(sequence));
        owners.next().map(|(rows, _)| rows)
    };
    let indexes = held.each_index().map(|(id, index)| {
        let rows = Rows::under(index.carriers());
        (Subject::Index(id), index.name().clone(), Some(rows))
    });
    let owned = held.owned().map(|(name, _)| name);
    let sequences = held.separate().map(|(name, _)| name).chain(owned);
    let sequences =
        sequences.map(|name| (Subject::Sequence(name.clone()), name.clone(), whose(name)));
    let own = match subject {
        Subject::Table(rows) => held.called(*rows),
        Subject::Sequence(name) if whose(name).is_some() => {
            return Err(Undeclared::Numbering(name.clone()));
        }
        Subject::Sequence(name) | Subject::View(name) | Subject::Type(name) => name.clone(),
        Subject::Column(..)
        | Subject::Rule(..)
        | Subject::Index(_)
        | Subject::Schema(_)
        | Subject::Function(_) => {
            return Err(Undeclared::Unsaid);
        }
    };
    let with = indexes.chain(sequences).filter(|(.., of)| {
        of.is_some_and(|of| matches!(subject, Subject::Table(rows) if *rows == of))
    });
    let with = with.map(|(other, name, _)| (other, name));
    settling(
        held,
        std::iter::once((subject.clone(), own)).chain(with),
        to,
    )
}

/// What is called otherwise once the schema of `held` called `name` is called
/// `now`, itself first, and how.
///
/// # Errors
///
/// [`Undeclared::Unnamed`] when the name of something would be too long.
pub(crate) fn rehoused(
    held: &Catalog,
    name: &Name,
    now: &Name,
) -> Result<Vec<(Subject, Name)>, Undeclared> {
    let mut all = vec![(Subject::Schema(name.clone()), now.clone())];
    all.extend(settling(held, held.within(name), now)?);
    Ok(all)
}

/// `subjects`, each with its name in the schema called `to` for the one that it
/// has, but for those that have that already.
fn settling(
    held: &Catalog,
    subjects: impl Iterator<Item = (Subject, Name)>,
    to: &Name,
) -> Result<Vec<(Subject, Name)>, Undeclared> {
    let settled = subjects.map(|(subject, name)| {
        let (_, own) = held.parts(&name);
        let now = to
            .over(own.as_str())
            .map_err(|_| Undeclared::Unnamed(name.clone()))?;
        Ok((name != now).then_some((subject, now)))
    });
    settled.filter_map(Result::transpose).collect()
}

/// The rows of a label of `held` that no table is of, which would be left
/// without a name once `subject` is called `now`: no row may have it.
#[must_use]
pub(crate) fn displaced(held: &Catalog, subject: &Subject, now: &Name) -> Option<Rows> {
    let Subject::Table(rows) = subject else {
        return None;
    };
    let [nodes, edges] = held.labelled(now);
    let other = match rows {
        Rows::Nodes(_) => nodes,
        Rows::Edges(_) => edges,
    };
    other.filter(|other| held.table(*other).is_none())
}

/// `held`, in which the table of `rows` is called `now`.
fn table(held: &Catalog, rows: Rows, now: &Name) -> Result<Catalog, Undeclared> {
    let name = held.called(rows);
    if !held.table(rows).is_some_and(Table::is_settled) {
        return Err(Undeclared::Busy(name));
    }
    is_free(held, now, &Subject::Table(rows))?;
    held.is_unread(&name, None)?;
    let displaced = displaced(held, &Subject::Table(rows), now);
    if let Some(other) = displaced {
        is_loose(held, other, now)?;
    }
    held.relabelled(rows, now)
}

/// Nothing, if the label of `rows`, which is called `now` and no table is of,
/// may go without a name.
fn is_loose(held: &Catalog, rows: Rows, now: &Name) -> Result<(), Undeclared> {
    if !is_given(rows.number()) {
        return Err(Undeclared::Foreign(rows.number()));
    }
    if let Rows::Nodes(label) = rows {
        let mut edges = held
            .edge_labels()
            .map(|(edges, name)| (Rows::Edges(edges), name));
        let anchored = edges.find(|(edges, _)| {
            let table = held.table(*edges);
            table.is_some_and(|table| table.anchors().any(|anchor| anchor == label))
        });
        if let Some((_, name)) = anchored {
            return Err(Undeclared::Needed(name.clone()));
        }
    }
    let is_indexed = held
        .each_index()
        .any(|(_, index)| rows.are(index.carriers()));
    if is_indexed {
        return Err(Undeclared::Occupied(now.clone()));
    }
    Ok(())
}

/// How the column `of` some rows is called `now` in the catalog after `held`.
///
/// # Errors
///
/// [`Undeclared::ColumnExists`], and [`Undeclared::Viewed`] when a view reads it.
pub(crate) fn moving(held: &Catalog, of: Owner, now: &Name) -> Result<Moving, Undeclared> {
    let (rows, from) = of;
    let to = held.property(now).ok_or(Undeclared::Unsaid)?;
    let moving = Moving::new(of, to);
    let columns = held.table(rows).map(Table::columns).unwrap_or_default();
    let mut named = columns.iter().filter_map(|column| {
        let name = held.property_name(column.property())?;
        Some((column.property(), name))
    });
    let is_other = |property| property != from || property == to;
    let other = named.find(|(property, name)| is_other(*property) && name.is_same(now));
    if let Some((_, other)) = other {
        return Err(Undeclared::ColumnExists(other.clone()));
    }
    // One may be by a property that is no column.
    if held.is_indexed(rows, to) {
        return Err(Undeclared::ColumnExists(now.clone()));
    }
    held.is_unread(&held.called(rows), held.property_name(from))?;
    Ok(moving)
}

/// `held`, in which the column `of` some rows is called `now`, as
/// [`moving`] says, and so in what clauses say, which `restate` reads.
fn column(
    held: &Catalog,
    (of, now): (Owner, &Name),
    restate: impl Restate,
) -> Result<Catalog, Undeclared> {
    let (moving, rows) = (moving(held, of, now)?, of.0);
    let [from, to] = moving.properties();
    let (called, before) = (held.called(rows), held.property_called(from));
    let next = held.recolumned(
        (rows, [from, to]),
        |tables| {
            let names = ([&before, now], &called);
            alteration::moved(tables, (moving, names), held.mark().next())
        },
        |indexes| {
            indexes.moved(
                |carriers| rows.are(carriers),
                |property| moving.under(property),
            )
        },
    )?;
    let table = next.table(rows);
    next.is_uncalled(rows, table.and_then(|table| table.column(to)))?;
    let names = [before, now.clone()];
    let names = names.each_ref().map(Name::as_str);
    let again = |catalog: &Catalog, its, clause: &Clause| {
        let written = recalled_in(clause.written(), names).ok()?;
        restate(catalog, its, &clause.rewritten(written))
    };
    restated(&next, |its, clause| its == rows && clause.has(from), again)
}

/// `next`, in which each clause that `is_it`, by the rows that it is of, is what
/// `restate` makes of it there.
fn restated(
    next: &Catalog,
    is_it: impl Fn(Rows, &Clause) -> bool,
    restate: impl Restate,
) -> Result<Catalog, Undeclared> {
    let again = |rows, clause: &Clause| {
        if is_it(rows, clause) {
            restate(next, rows, clause)
        } else {
            Some(clause.clone())
        }
    };
    let restated = next.restated(again);
    restated.map_err(|(rows, lost)| Undeclared::Referred(rows, told(next, lost)))
}

/// What is called so that goes by a clause.
fn told(held: &Catalog, teller: Teller) -> Name {
    match teller {
        Teller::Condition(name) => name,
        Teller::Column(property) => held.property_called(property),
    }
}

/// `next`, in which each column of a domain that goes by the second of two types goes by
/// its own as `confine` says: a type that was called by the first is called by the second.
///
/// # Errors
///
/// [`Undeclared::Confined`] when a domain comes to nothing.
fn reconfined(
    next: &Catalog,
    [name, now]: [&Name; 2],
    confine: impl Confine,
) -> Result<Catalog, Undeclared> {
    next.reconfined(|column| {
        let Some(domain) = column.domain() else {
            return Ok(column.clone());
        };
        let domain = if domain == name { now } else { domain };
        if !next.domains().goes_by(domain, now) {
            return Ok(column.clone());
        }
        let under = confine(next, domain, column.property());
        let lost = || Undeclared::Confined(domain.clone());
        Ok(column.clone().confined(Some(under.ok_or_else(lost)?)))
    })
}

/// The next catalog after `held`, in which the domain called `name` is `domain`, and what
/// `restate` makes in it of each clause that goes by that: where its columns go by what it
/// was, and where they go by what it is, as `confine` says.
///
/// # Errors
///
/// [`Undeclared::NoType`], [`Undeclared::Referred`] when a clause comes to nothing, and
/// [`Undeclared::Confined`] when a domain does.
pub(crate) fn turned(
    held: &Catalog,
    (name, domain): (&Name, &Domain),
    restate: impl Restate,
    confine: impl Confine,
) -> Result<[Catalog; 2], Undeclared> {
    let version = held.version().saturating_add(1);
    let next = held.retyped(|tables| tables.turned(name, domain, version))?;
    let is_it = |_, clause: &_| is_typed_by(&next, clause, name);
    let next = restated(&next, is_it, restate)?;
    let after = reconfined(&next, [name, name], confine)?;
    Ok([next, after])
}

/// Nothing, unless a clause of `held` names the type called `name`.
///
/// # Errors
///
/// [`Undeclared::Referred`].
fn is_untold(held: &Catalog, name: &Name) -> Result<(), Undeclared> {
    let found = held.clauses().find(|(.., clause)| clause.is_typed_by(name));
    found.map_or(Ok(()), |(rows, teller, _)| {
        Err(Undeclared::Referred(rows, teller))
    })
}

/// Whether `clause` names in `held` the type called `name`, or a domain that goes by it.
fn is_typed_by(held: &Catalog, clause: &Clause, name: &Name) -> bool {
    let mut types = clause.types().iter();
    types.any(|of| held.domains().goes_by(of, name))
}

/// Whether `clause`, of `rows` in `held`, says something by the enumerated type
/// called `name`, or of a column that has values of it.
fn is_told_by(held: &Catalog, (rows, clause): (Rows, &Clause), name: &Name) -> bool {
    let is_of = |property| {
        let column = held.table(rows).and_then(|table| table.column(property));
        let of = column.and_then(Column::enumerated);
        of.is_some_and(|of| of.is_same(name))
    };
    is_typed_by(held, clause, name) || clause.properties().any(is_of)
}

/// The clauses of `held` that go by the enumerated type called `name`, with the
/// rows that each is of, and what goes by it.
pub(crate) fn told_by<'c>(
    held: &'c Catalog,
    name: &'c Name,
) -> impl Iterator<Item = (Rows, Name, &'c Clause)> {
    held.clauses()
        .filter(move |(rows, _, clause)| is_told_by(held, (*rows, clause), name))
}

/// The next catalog after `held`, in which the enumerated type called `name` has
/// `labels`, and what `restate` makes in it of each clause that goes by them.
///
/// # Errors
///
/// [`Undeclared::NoType`], and [`Undeclared::Referred`] when a clause comes to
/// nothing.
pub(crate) fn relabelled(
    held: &Catalog,
    (name, labels): (&Name, Vec<String>),
    restate: impl Restate,
    confine: impl Confine,
) -> Result<Catalog, Undeclared> {
    let next = held.retyped(|tables| tables.labelled(name, labels))?;
    let is_it = |rows, clause: &_| is_told_by(&next, (rows, clause), name);
    reconfined(&restated(&next, is_it, restate)?, [name, name], confine)
}

/// The next catalog after `held`, in which the enumerated type or the domain called
/// `name` is called `now`, by which `confine` says how a column goes by its domain.
///
/// # Errors
///
/// [`Undeclared::NoType`] and [`Undeclared::TypeExists`], and
/// [`Undeclared::Referred`] and [`Undeclared::Viewed`] when a clause or a view
/// names it, and [`Undeclared::Confined`] when a rule of a domain does.
pub(crate) fn retitled(
    held: &Catalog,
    name: &Name,
    now: &Name,
    confine: impl Confine,
) -> Result<Catalog, Undeclared> {
    let name = titled(held, name)?;
    is_untold(held, name)?;
    held.is_untyped(name)?;
    if let Some(domain) = held.domains().told_by(name) {
        return Err(Undeclared::Confined(domain.clone()));
    }
    let subjects = [name, now].map(|name| Subject::Type(name.clone()));
    let next = held.retold(subjects.each_ref());
    let next = next.retyped(|tables| tables.retitled(name, now))?;
    reconfined(&next, [name, now], confine)
}

/// What the enumerated type or the domain of `held` is called that is called `name`,
/// whatever the case of its ASCII letters.
fn titled<'c>(held: &'c Catalog, name: &Name) -> Result<&'c Name, Undeclared> {
    let called = held.enumerated(name).map(|(called, _)| called);
    let called = called.or_else(|| Some(held.domains().get(name)?.0));
    called.ok_or_else(|| Undeclared::NoType(name.clone()))
}

/// The next catalog after `held`, without the enumerated type or the domain called `name`.
///
/// # Errors
///
/// [`Undeclared::NoType`], and when something needs it [`Undeclared::Typed`]
/// for a column, [`Undeclared::Confined`] for a domain, and [`Undeclared::Referred`] and [`Undeclared::Viewed`] as for
/// another name.
pub fn unenumerated(held: &Catalog, name: &Name) -> Result<Catalog, Undeclared> {
    let name = titled(held, name)?;
    is_untold(held, name)?;
    held.unenumerating(name)
}

/// Nothing, unless something in `held` that SQL reads as a table has the name
/// `now`, but for `own` in another case.
fn is_free(held: &Catalog, now: &Name, own: &Subject) -> Result<(), Undeclared> {
    let called = match own {
        Subject::Table(rows) => Some(held.called(*rows)),
        Subject::View(name) | Subject::Sequence(name) => Some(name.clone()),
        Subject::Column(..)
        | Subject::Rule(..)
        | Subject::Index(_)
        | Subject::Type(_)
        | Subject::Schema(_)
        | Subject::Function(_) => None,
    };
    // It is to be called otherwise than it is.
    let own = called.is_some_and(|called| called != *now).then_some(own);
    let own: &[Subject] = own.map_or(&[], std::slice::from_ref);
    held.taken(now, own).map_or(Ok(()), Err)
}

/// `held`, in which the key, the reference or the condition of the table of
/// `rows` that is called `name` is called `now`, with the index of a key.
fn rule(held: &Catalog, (rows, name): (Rows, &Name), now: &Name) -> Result<Catalog, Undeclared> {
    let table = held.table(rows);
    let key = table.and_then(|table| table.key(name)).is_some();
    let subjects = [
        &Subject::Rule(rows, name.clone()),
        &Subject::Rule(rows, now.clone()),
    ];
    let called = held.called(rows);
    held.retold(subjects).turned(
        |tables| alteration::recalled(tables, (rows, &called), [name, now]),
        |indexes| {
            if key {
                recalled(indexes, name, now)
            } else {
                as_they_are(indexes)
            }
        },
    )
}

/// `held`, in which what is told by `id` as an index is called `now`, with the
/// key that it is of.
fn index(held: &Catalog, id: IndexId, now: &Name) -> Result<Catalog, Undeclared> {
    let found = held.each_index().find(|(other, _)| *other == id);
    let (_, index) = found.ok_or(Undeclared::Unsaid)?;
    let name = index.name();
    let rows = Rows::under(index.carriers());
    if held
        .table(rows)
        .is_some_and(|table| table.key(name).is_some())
    {
        return rule(held, (rows, name), now);
    }
    let tables = |tables: &Tables| Ok(tables.clone());
    held.turned(tables, |indexes| recalled(indexes, name, now))
}

/// The next catalog after `held`, with `key` in the table of `rows` as well, which
/// the index called `index` sees to by now, and goes by the name of the key from here
/// on.
///
/// # Errors
///
/// Those of [`Catalog::bind`], [`Undeclared::NoIndex`] and
/// [`Undeclared::IndexExists`].
pub fn adopted(
    held: &Catalog,
    (rows, key): (Rows, &Key),
    index: &Name,
) -> Result<Catalog, Undeclared> {
    let bound = held.bind(rows, key)?;
    let found = bound.index_named(index).filter(|_| index != key.name());
    if found.is_none() {
        return Ok(bound);
    }
    let tables = |tables: &Tables| Ok(tables.clone());
    bound.turned(tables, |indexes| recalled(indexes, index, key.name()))
}

/// `indexes`, of which the one called `name` is called `now`.
fn recalled(indexes: &Indexes, name: &Name, now: &Name) -> Result<Indexes, Undeclared> {
    if indexes.named(now).is_some() {
        return Err(Undeclared::IndexExists(now.clone()));
    }
    let recalled = indexes.recalled(name, now);
    recalled.ok_or_else(|| Undeclared::NoIndex(name.clone()))
}

/// `indexes`, none of which is called otherwise.
#[expect(clippy::unnecessary_wraps, reason = "others may fail")]
fn as_they_are(indexes: &Indexes) -> Result<Indexes, Undeclared> {
    Ok(indexes.clone())
}

/// What `now`, the next catalog after `held`, calls otherwise of what someone
/// may be allowed to see by name.
#[must_use]
pub fn recalls(held: &Catalog, now: &Catalog) -> Vec<Recall> {
    let nodes = held.node_labels().filter_map(|(label, name)| {
        let other = now.node_label_name(label).filter(|other| *other != name)?;
        Some(Recall::label(Selected::Nodes(name.clone()), other.clone()))
    });
    let edges = held.edge_labels().filter_map(|(label, name)| {
        let other = now.edge_label_name(label).filter(|other| *other != name)?;
        Some(Recall::label(Selected::Edges(name.clone()), other.clone()))
    });
    let columns = now.each_table().filter_map(|(rows, table)| {
        let columns = held.table(rows)?.columns();
        let is_as_wide = columns.len() == table.columns().len();
        let both = columns.iter().zip(table.columns());
        let mut both = both.map(|(one, other)| [one.property(), other.property()]);
        let [before, after] = both.find(|[one, other]| is_as_wide && one != other)?;
        let names = [
            held.property_name(before)?.clone(),
            now.property_name(after)?.clone(),
        ];
        let of = match rows {
            Rows::Nodes(label) => Selected::Nodes(held.node_label_name(label)?.clone()),
            Rows::Edges(label) => Selected::Edges(held.edge_label_name(label)?.clone()),
        };
        Some(Recall::column(of, names))
    });
    nodes.chain(edges).chain(columns).collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use lara_graph::NodeLabel;
    use oleaph_data::{PropertyId, Record};

    use super::*;
    use crate::catalog::index::Sharing;
    use crate::catalog::numbers::Named;
    use crate::catalog::permit::{Extent, Permit, Right};
    use crate::catalog::table::alteration::tests::{KNOWS, PERSON, begun, counting, done};
    use crate::catalog::table::preset::Filling;

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// `held` once `subject` is called `now`.
    fn called(held: &Catalog, subject: &Subject, now: &str) -> Result<Catalog, Undeclared> {
        renamed(
            held,
            (subject, &name(now)),
            |_: &Catalog, _, clause: &Clause| Some(clause.clone()),
            |_: &Catalog, _: &Name, _| None,
        )
    }

    #[test]
    fn only_what_has_another_name_is_recalled() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let (both, knows) = done(&people, KNOWS);
        let held = both.learn([&Named::Property(name("years"))]).unwrap();
        assert_eq!(recalls(&held, &held), []);

        let human = called(&held, &Subject::Table(person), "human").unwrap();
        let person_label = Selected::Nodes(name("person"));
        assert_eq!(
            recalls(&held, &human),
            [Recall::label(person_label, name("human"))]
        );

        let likes = called(&held, &Subject::Table(knows), "likes").unwrap();
        let knows_label = Selected::Edges(name("knows"));
        assert_eq!(
            recalls(&held, &likes),
            [Recall::label(knows_label, name("likes"))]
        );

        let age = held.property(&name("age")).unwrap();
        let older = called(&held, &Subject::Column(person, age), "years").unwrap();
        let table = Selected::Nodes(name("person"));
        let names = [name("age"), name("years")];
        assert_eq!(recalls(&held, &older), [Recall::column(table, names)]);
        let (wider, _) = done(&held, "ALTER TABLE person ADD COLUMN size INTEGER");
        assert_eq!(recalls(&held, &wider), []);
    }

    #[test]
    fn a_column_is_called_as_no_other_is() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let whole = Named::Property(name("NAME"));
        let held = people
            .learn([&whole, &Named::Property(name("years"))])
            .unwrap();
        let age = held.property(&name("age")).unwrap();
        let to = |now: &str| called(&held, &Subject::Column(person, age), now);
        let exists = |column: &str| Err(Undeclared::ColumnExists(name(column)));
        assert_eq!(to("name"), exists("name"));
        assert_eq!(to("NAME"), exists("name"));
        assert_eq!(to("age"), exists("age"));
        let preset = |of: &Catalog, called: &str| {
            let property = of.property(&name(called)).unwrap();
            let column = of.table(person).unwrap().column(property).unwrap();
            column.preset().cloned()
        };
        let before = preset(&held, "age");
        assert!(before.is_some());
        assert_eq!(preset(&to("years").unwrap(), "years"), before);
    }

    #[test]
    fn a_rule_is_told_again_where_it_reads_the_column() {
        let mine = "CREATE TABLE pet (age INTEGER CHECK (age > 0), size INTEGER CHECK (size > 1))";
        let (one, pet) = done(&Catalog::default(), mine);
        let (both, _) = done(&one, "CREATE TABLE toy (age INTEGER CHECK (age > 2))");
        let held = both.learn([&Named::Property(name("years"))]).unwrap();
        let age = held.property(&name("age")).unwrap();
        let told = RefCell::new(Vec::new());
        let again = |_: &Catalog, rows, clause: &Clause| {
            told.borrow_mut().push((rows, clause.written().to_owned()));
            Some(clause.clone())
        };
        let by = (&Subject::Column(pet, age), &name("years"));
        assert!(renamed(&held, by, again, |_: &Catalog, _: &Name, _| None).is_ok());
        let told = told.into_inner();
        let [(rows, written)] = told.as_slice() else {
            panic!("told again: {told:?}");
        };
        assert_eq!(*rows, pet);
        assert!(written.contains("years"), "{written}");
    }

    #[test]
    fn a_table_is_called_the_same_only_in_another_case() {
        let (held, person) = done(&Catalog::default(), PERSON);
        let to = |now: &str| called(&held, &Subject::Table(person), now);
        assert_eq!(to("person"), Err(Undeclared::Exists(name("person"))));
        let next = to("Person").unwrap();
        assert_eq!(next.called(person).as_str(), "Person");
    }

    #[test]
    fn a_reference_goes_by_a_column_whatever_that_is_called() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let refer = "ALTER TABLE person ADD COLUMN boss INTEGER REFERENCES person";
        let (bossed, _) = done(&people, refer);
        let held = bossed.learn([&Named::Property(name("lead"))]).unwrap();
        let boss = held.property(&name("boss")).unwrap();
        let id = held.property(&name("id")).unwrap();
        let lead = held.property(&name("lead")).unwrap();
        for (column, by, key) in [(boss, lead, id), (id, boss, lead)] {
            let next = called(&held, &Subject::Column(person, column), "lead").unwrap();
            let [reference] = next.table(person).unwrap().references() else {
                panic!("one names another");
            };
            assert_eq!(reference.by().alone(), Some(by));
            assert_eq!(reference.key().alone(), Some(key));
        }
    }

    #[test]
    fn a_key_goes_by_a_column_whatever_that_is_called() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let held = people.learn([&Named::Property(name("title"))]).unwrap();
        let told = held.property(&name("name")).unwrap();
        let next = called(&held, &Subject::Column(person, told), "title").unwrap();
        let by = |of: &Catalog, called: &str| {
            let property = of.property(&name(called)).unwrap();
            let keys = of.table(person).unwrap().keys().iter();
            keys.filter(|key| key.by().parts().any(|part| *part == property))
                .count()
        };
        assert_eq!([by(&held, "name"), by(&held, "title")], [1, 0]);
        assert_eq!([by(&next, "name"), by(&next, "title")], [0, 1]);
    }

    #[test]
    fn what_numbers_a_column_begins_with_each_name_of_it() {
        let sql = "CREATE TABLE pet (no SERIAL PRIMARY KEY)";
        let (one, pet) = done(&Catalog::default(), sql);
        let first = one.learn([&Named::Property(name("nr"))]).unwrap();
        let to = |held: &Catalog, [from, now]: [&str; 2]| {
            let property = held.property(&name(from)).unwrap();
            called(held, &Subject::Column(pet, property), now).unwrap()
        };
        let sequence = |held: &Catalog| {
            let column = held.table(pet).unwrap().columns().first().unwrap();
            column.sequence(pet).unwrap()
        };
        let other = to(&first, ["no", "nr"]);
        let back = to(&other, ["nr", "no"]);
        assert_ne!(sequence(&other), sequence(&first));
        assert_ne!(sequence(&back), sequence(&first), "of the same property");
        // Whatever counts by it goes along.
        let copy = "CREATE TABLE copy (at INT DEFAULT nextval('pet_no_seq'))";
        let (both, copy) = done(&first, copy);
        let next = to(&both, ["no", "nr"]);
        let counting = next.table(copy).unwrap().columns().first().unwrap();
        assert_eq!(counting.filling(), Some(Filling::Next(sequence(&next))));
    }

    #[test]
    fn what_a_column_has_goes_with_it() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let own = counting(&people, "CREATE SEQUENCE own OWNED BY person.age");
        let held = own.learn([&Named::Property(name("years"))]).unwrap();
        let property = |called: &str| held.property(&name(called)).unwrap();
        let (age, title) = (property("age"), property("name"));
        let next = called(&held, &Subject::Column(person, age), "years").unwrap();
        let counts = |column: &str| {
            let right = Right::Update(Extent::Property(name(column)));
            let permit = Permit::new(Selected::Nodes(name("person")), right);
            let allowed = std::iter::once(permit).collect();
            next.countable(&next.writable(&allowed, &[])).len()
        };
        assert_eq!([counts("years"), counts("name")], [1, 0]);

        let to = moving(&held, (person, age), &name("years")).unwrap();
        let record = |of: PropertyId| Record::of([(title, vec![1]), (of, vec![2])]).unwrap();
        assert_eq!(to.record(&record(age)), Some(record(property("years"))));
        assert_eq!(to.record(&Record::of([(title, vec![1])]).unwrap()), None);
    }

    #[test]
    fn a_label_goes_without_a_name_when_nothing_needs_it() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let subject = Subject::Table(person);
        let human = Named::NodeLabel(name("human"));
        let foreign = people.call(7, &human).unwrap();
        let to = |of: &Catalog| called(of, &subject, "human");
        assert_eq!(to(&foreign), Err(Undeclared::Foreign(7)));

        let held = people.learn([&human]).unwrap();
        let label = held.node_label(&name("human")).unwrap();
        let next = to(&held).unwrap();
        assert_ne!(next.node_label(&name("human")), Some(label));

        let (needed, _) = begun(&held, "CREATE EDGE TABLE likes (FROM human TO human)");
        assert_eq!(to(&needed.unwrap()), Err(Undeclared::Needed(name("likes"))));

        let indexed = |of: NodeLabel| {
            let by = (of, PropertyId::new(1));
            held.index(&name("i"), by, Sharing::Many).unwrap().0
        };
        let occupied = Err(Undeclared::Occupied(name("human")));
        assert_eq!(to(&indexed(label)), occupied);
        let own = held.node_label(&name("person")).unwrap();
        assert!(
            to(&indexed(own)).is_ok(),
            "an index of what is called otherwise"
        );
    }

    #[test]
    fn a_table_goes_to_another_schema_with_what_is_its_own() {
        let shop = name("shop");
        let housed = Catalog::default().house(&shop).unwrap();
        let (held, item) = done(&housed, "CREATE TABLE shop.item (id SERIAL)");
        let (held, _) = done(&held, "CREATE TABLE shop.part (id SERIAL)");
        let held = counting(&held, "CREATE SEQUENCE s");
        let public = name("public");
        let settled = |subject: &Subject, to: &Name| {
            let settled = resettled(&held, subject, to)?;
            Ok(settled
                .into_iter()
                .map(|(_, now)| now.to_string())
                .collect::<Vec<_>>())
        };
        let table = Subject::Table(item);
        assert_eq!(settled(&table, &public).unwrap(), ["item", "item_id_seq"]);
        let gone = name("gone");
        assert_eq!(settled(&table, &gone), Err(Undeclared::NoSchema(gone)));
        let free = Subject::Sequence(name("s"));
        assert_eq!(settled(&free, &shop).unwrap(), ["shop.s"]);
        let own = name("shop.item_id_seq");
        let numbering = Undeclared::Numbering(own.clone());
        assert_eq!(settled(&Subject::Sequence(own), &public), Err(numbering));
    }
}
