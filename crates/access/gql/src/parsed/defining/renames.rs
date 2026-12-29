//! What statements have be called otherwise.

use leaph_sql::schema::{Commented, Part, Relation, Rename};

use super::comments::found;
use super::conditions::again;
use super::{TableChange, Unmade, missing, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Moving;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::renaming;
use crate::catalog::table::{Rows, Undeclared};

/// Something that is there, and what it is to be called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renaming {
    subject: Subject,
    now: Name,
}

impl Renaming {
    /// The rows of a label without a table that has no name any more after this:
    /// it can be made only when there are none.
    #[must_use]
    pub fn displaced(&self, held: &Catalog) -> Option<(Rows, Name)> {
        let rows = renaming::displaced(held, &self.subject, &self.now)?;
        Some((rows, held.called(rows)))
    }

    /// What rows have elsewhere after this, if it is a column.
    ///
    /// # Errors
    ///
    /// As [`Self::done`].
    pub fn moving(&self, held: &Catalog) -> Result<Option<Moving>, Undeclared> {
        let Subject::Column(rows, property) = self.subject else {
            return Ok(None);
        };
        renaming::moving(held, (rows, property), &self.now).map(Some)
    }

    /// The catalog after `held`, in which it is called so.
    ///
    /// # Errors
    ///
    /// When it is not there any more, something else is called so, or a view or a
    /// condition names it.
    pub fn done(&self, held: &Catalog) -> Result<Catalog, Undeclared> {
        renaming::renamed(held, (&self.subject, &self.now), again)
    }
}

/// What `rename` makes, by the numbers of `catalog`.
pub(super) fn made(rename: &Rename, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let whole = whole(rename, catalog)?;
    let of = || rename.name().to_owned();
    let subject = match (found(&whole, catalog), rename.part()) {
        (Err(Unmade::Astray(why)), _) => {
            return Ok(TableChange::Astray(why, missing(rename.missing())));
        }
        (whole, Part::Whole) => whole?,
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
    let now = name(rename.to())?;
    Ok(TableChange::Rename(Renaming { subject, now }))
}

/// What `rename` names, whatever part of it is meant. `ALTER TABLE` may say
/// whichever SQL reads as a table.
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
        _ => return Err(refused("another name for this").into()),
    })
}

#[cfg(test)]
mod tests {
    use crate::catalog::table::tests::{PERSON, done, indexed};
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
