//! What statements have be called otherwise.

use leaph_sql::schema::{Commented, Part, Relation, Rename};

use super::comments::found;
use super::conditions::{again, confined};
use super::views::functions::untaught;
use super::{TableChange, Unmade, beside, house, missing, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Moving;
use crate::catalog::table::alteration::renaming;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::{Rows, Undeclared};
use crate::plan::lower::Refused;

/// Something that is there, and what it is to be called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renaming(What);

/// What is to be called otherwise, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    /// This alone.
    Named(Subject, Name),
    /// This and what goes with it, by the names that they have in the schema called
    /// that.
    Moved(Subject, Name),
    /// The schema of the first name, by the second, and all in it with that.
    Schema([Name; 2]),
}

impl Renaming {
    /// Each that is to be called otherwise in the catalog after `held`, and how.
    fn each(&self, held: &Catalog) -> Result<Vec<(Subject, Name)>, Undeclared> {
        match &self.0 {
            What::Named(subject, now) => Ok(vec![(subject.clone(), now.clone())]),
            What::Moved(subject, to) => renaming::resettled(held, subject, to),
            What::Schema([name, now]) => renaming::rehoused(held, name, now),
        }
    }

    /// The rows of labels without a table that have no name any more after this:
    /// it can be made only when there are none.
    ///
    /// # Errors
    ///
    /// As [`Self::done`].
    pub fn displaced(&self, held: &Catalog) -> Result<Vec<(Rows, Name)>, Undeclared> {
        let each = self.each(held)?;
        let displaced = each.iter().filter_map(|(subject, now)| {
            let rows = renaming::displaced(held, subject, now)?;
            Some((rows, held.called(rows)))
        });
        Ok(displaced.collect())
    }

    /// What rows have elsewhere after this, if it is a column.
    ///
    /// # Errors
    ///
    /// As [`Self::done`].
    pub fn moving(&self, held: &Catalog) -> Result<Option<Moving>, Undeclared> {
        let What::Named(Subject::Column(rows, property), now) = &self.0 else {
            return Ok(None);
        };
        renaming::moving(held, (*rows, *property), now).map(Some)
    }

    /// The catalog after `held`, in which it is called so.
    ///
    /// # Errors
    ///
    /// When it is not there any more, something else is called so, or a view or a
    /// condition names it.
    pub fn done(&self, held: &Catalog) -> Result<Catalog, Undeclared> {
        let mut each = self.each(held)?.into_iter();
        each.try_fold(held.clone(), |held, (subject, now)| {
            if let Subject::Function(callee) = &subject {
                // What calls it says what it was called.
                let _without = untaught(&held, callee)?;
            }
            renaming::renamed(&held, (&subject, &now), again, confined)
        })
    }
}

/// What `rename` makes, by the numbers of `catalog`.
pub(super) fn made(rename: &Rename, catalog: &Catalog) -> Result<TableChange, Unmade> {
    if rename.relation() == Relation::Schema {
        let (name, now) = (name(rename.name())?, house(rename.to())?);
        let called = catalog.schema(&name).cloned();
        let called = called.ok_or(Undeclared::NoSchema(name))?;
        return Ok(TableChange::Rename(Renaming(What::Schema([called, now]))));
    }
    let whole = whole(rename, catalog)?;
    let of = || rename.name().to_owned();
    let subject = match (found(&whole, catalog), rename.part()) {
        (Err(Unmade::Astray(why)), _) => {
            return Ok(TableChange::Astray(why, missing(rename.missing())));
        }
        (whole, Part::Whole) => whole?,
        (whole, Part::Schema) => {
            return Ok(TableChange::Rename(moved(whole?, rename.to())?));
        }
        (Ok(Subject::Table(_)), Part::Column(column)) => {
            let (table, column) = (of(), column.clone());
            found(&Commented::Column { table, column }, catalog)?
        }
        (Ok(Subject::Table(_)), Part::Constraint(name)) => {
            let (table, name) = (of(), name.clone());
            found(&Commented::Constraint { table, name }, catalog)?
        }
        (other, _) => {
            let _whole = other?;
            return Err(refused("another name for this part of it").into());
        }
    };
    let now = renamed(&subject, rename.to(), catalog)?;
    Ok(TableChange::Rename(Renaming(What::Named(subject, now))))
}

/// How `subject` goes to the schema called `to`.
pub(super) fn moved(subject: Subject, to: &str) -> Result<Renaming, Refused> {
    Ok(Renaming(What::Moved(subject, name(to)?)))
}

/// `now`, as the name of what `subject` is in `catalog`, which stays in its schema.
fn renamed(subject: &Subject, now: &str, catalog: &Catalog) -> Result<Name, Refused> {
    let whole = match subject {
        Subject::Table(rows) => Some(catalog.called(*rows)),
        Subject::Rule(rows, name) => {
            // A key has the name of its index.
            let table = catalog.table(*rows);
            let key = table.and_then(|table| table.key(name));
            key.map(|key| key.name().clone())
        }
        Subject::Index(id) => {
            let index = catalog.each_index().find(|(other, _)| other == id);
            index.map(|(_, index)| index.name().clone())
        }
        Subject::Sequence(name) | Subject::View(name) | Subject::Type(name) => Some(name.clone()),
        Subject::Column(..) | Subject::Schema(_) | Subject::Function(_) => None,
    };
    whole.map_or_else(|| name(now), |whole| beside(&whole, now, catalog))
}

/// What `rename` names, whatever part of it is meant. `ALTER TABLE` may say
/// whichever SQL reads as a table.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
fn whole(rename: &Rename, catalog: &Catalog) -> Result<Commented, Unmade> {
    let called = rename.name().to_owned();
    Ok(match rename.relation() {
        Relation::Table => {
            let kinds = [
                Commented::Table,
                Commented::View,
                Commented::Sequence,
                Commented::Index,
            ];
            let mut kinds = kinds.into_iter().map(|kind| kind(called.clone()));
            let there = kinds.find(|kind| found(kind, catalog).is_ok());
            there.unwrap_or(Commented::Table(called))
        }
        Relation::Index => Commented::Index(called),
        Relation::Sequence => Commented::Sequence(called),
        Relation::View => Commented::View(called),
        Relation::MaterializedView => Commented::MaterializedView(called),
        Relation::Domain => Commented::Domain(called),
        _ => return Err(refused("another name for this").into()),
    })
}

#[cfg(test)]
mod tests {
    use crate::catalog::table::alteration::tests::{PERSON, done, indexed};
    use crate::catalog::{Catalog, Named};
    use crate::parsed::{Parsed, Unfit};
    use crate::{Definition, Name, Text};

    #[test]
    fn only_a_column_is_to_have_a_number_by_another_name() {
        let (people, person) = done(&Catalog::default(), PERSON);
        let (catalog, _) = indexed(&people, "by_age", person, "age");
        let names = |sql: &str| {
            let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(sql)) else {
                panic!("{sql} declares nothing");
            };
            let definition = Definition::of(&defining, &catalog).unwrap();
            definition.names().unwrap()
        };
        let years = Named::Property(Name::new("years").unwrap());
        assert_eq!(names("ALTER TABLE person RENAME age TO years"), [years]);
        for sql in [
            "ALTER TABLE person RENAME TO human",
            "ALTER INDEX by_age RENAME TO aged",
            "ALTER TABLE person RENAME CONSTRAINT person_pkey TO sole",
        ] {
            assert_eq!(names(sql), [], "{sql}");
        }
    }
}
