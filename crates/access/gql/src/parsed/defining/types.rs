//! Enumerated types as statements declare them, change them and drop them, and what
//! becomes of the columns of a type that is another.

use leaph_sql::schema::{AlterType, CreateType, Dropped, LabelPlace, TypeChange};

use super::conditions::{again, confined};
use super::renames::moved;
use super::{TableChange, Unmade, beside, column, dependents, existing, missing, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::alteration::renaming;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::domain::{Check, Domain};
use crate::catalog::table::preset::Filling;
use crate::catalog::table::{Column, Rows, Undeclared};
use crate::parsed::indexing::Otherwise;
use crate::parsed::views::quotes;

/// What an enumerated type is to become, or a domain.
///
/// Rows keep the text of a label. So one that is to be another is there beside
/// that until no row has it. What a domain holds back it holds back from the beginning,
/// and then each column in turn goes by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relabelling {
    name: Name,
    change: Change,
}

/// What becomes of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    /// It has this label as well.
    Add(String, Place, Otherwise),
    /// The second of these is in place of the first.
    Reword([String; 2]),
    /// It is called this.
    Rename(Name),
    /// It is as it was: its labels are texts already where one is asked for, and
    /// read from them.
    Cast,
    /// It is a domain, and is this.
    Confine(Box<Domain>),
}

/// Where a label is among the others.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Last,
    Before(String),
    After(String),
}

impl Relabelling {
    /// That of the domain called `name`, which is to be `domain`.
    pub(super) fn confine(name: Name, domain: Domain) -> Self {
        let change = Change::Confine(Box::new(domain));
        Self { name, change }
    }

    /// What to do when it has the label that it is to have as well.
    #[must_use]
    pub const fn otherwise(&self) -> Otherwise {
        match self.change {
            Change::Add(_, _, otherwise) => otherwise,
            Change::Reword(_) | Change::Rename(_) | Change::Cast | Change::Confine(_) => {
                Otherwise::Fails
            }
        }
    }

    /// The catalog after `held`, by which rows may have what they are to have.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`], [`Undeclared::LabelExists`], [`Undeclared::NoLabel`]
    /// and [`Undeclared::TypeExists`], and [`Undeclared::Referred`] and
    /// [`Undeclared::Viewed`] when a condition or a view says what is to go.
    pub fn begun(&self, held: &Catalog) -> Result<Catalog, Undeclared> {
        match &self.change {
            Change::Add(label, place, _) => self.with(held, label, place),
            Change::Reword([before, now]) => {
                self.is_unsaid(held, before)?;
                self.with(held, now, &Place::After(before.clone()))
            }
            Change::Rename(now) => renaming::retitled(held, &self.name, now, confined),
            Change::Cast => self.labels(held).map(|_| held.clone()),
            Change::Confine(domain) => self.confining(held, domain),
        }
    }

    /// What is to become of columns in `held`, which is after [`Self::begun`], for
    /// their rows to have what they are to have, each with the rows of its table.
    #[must_use]
    pub fn columns(&self, held: &Catalog) -> Vec<(Rows, Alteration)> {
        let labels = match &self.change {
            Change::Reword(labels) => labels,
            Change::Confine(_) => return self.confined(held),
            Change::Add(..) | Change::Rename(_) | Change::Cast => return Vec::new(),
        };
        let reworded = held.enumerating(&self.name).map(|(rows, column)| {
            let after = column::reworded(column, labels);
            (rows, Alteration::new([column.clone(), after]))
        });
        reworded.collect()
    }

    /// The catalog after `held`, in which rows have only what they are to have.
    ///
    /// # Errors
    ///
    /// As [`Self::begun`].
    pub fn done(&self, held: &Catalog) -> Result<Catalog, Undeclared> {
        let Change::Reword([before, _]) = &self.change else {
            return Ok(held.clone());
        };
        let mut labels = self.labels(held)?;
        labels.retain(|label| label != before);
        renaming::relabelled(held, (&self.name, labels), again, confined)
    }

    /// The catalog after `held`, in which it is `domain`: its columns go by that at once
    /// only where there is no value that it holds back.
    fn confining(&self, held: &Catalog, domain: &Domain) -> Result<Catalog, Undeclared> {
        let there = held.domains().get(&self.name);
        let (name, before) = there.ok_or_else(|| Undeclared::NoType(self.name.clone()))?;
        let next = renaming::turned(held, (name, domain), again)?;
        // That it can be is known now, whenever they go by it.
        let after = renaming::reconfined(&next, [name, name], confined)?;
        Ok(if domain.is_as_wide_as(before) {
            after
        } else {
            next
        })
    }

    /// What is to become of the columns in `held` that do not go yet by what it is.
    fn confined(&self, held: &Catalog) -> Vec<(Rows, Alteration)> {
        let columns = held.each_table().flat_map(|(rows, table)| {
            let columns = table.columns().iter();
            columns.map(move |column| (rows, column))
        });
        let confined = columns.filter_map(|(rows, column)| {
            let of = column.domain()?;
            if !held.domains().goes_by(of, &self.name) {
                return None;
            }
            let under = confined(held, of, column.property())?;
            let after = column.clone().confined(Some(under));
            let is_another = after != *column;
            is_another.then(|| (rows, Alteration::new([column.clone(), after])))
        });
        confined.collect()
    }

    /// The labels that it has in `held`.
    fn labels(&self, held: &Catalog) -> Result<Vec<String>, Undeclared> {
        let there = held.enumerated(&self.name);
        let (_, there) = there.ok_or_else(|| Undeclared::NoType(self.name.clone()))?;
        Ok(there.says().labels().to_vec())
    }

    /// The catalog after `held`, with `label` at its `place`.
    fn with(&self, held: &Catalog, label: &str, place: &Place) -> Result<Catalog, Undeclared> {
        let mut labels = self.labels(held)?;
        if labels.iter().any(|there| there == label) {
            return Err(Undeclared::LabelExists(label.into()));
        }
        let found = |other: &str| {
            let nth = labels.iter().position(|there| there == other);
            nth.ok_or_else(|| Undeclared::NoLabel(other.into()))
        };
        let place = match place {
            Place::Last => labels.len(),
            Place::Before(other) => found(other)?,
            Place::After(other) => found(other)?.saturating_add(1),
        };
        labels.insert(place, label.to_owned());
        renaming::relabelled(held, (&self.name, labels), again, confined)
    }

    /// Nothing, unless a clause of `held` that goes by the type, or a view that
    /// does, says `label`.
    fn is_unsaid(&self, held: &Catalog, label: &str) -> Result<(), Undeclared> {
        let mut clauses = renaming::told_by(held, &self.name);
        let says = clauses.find(|(.., one)| quotes(one.written(), label));
        if let Some((rows, name, _)) = says {
            return Err(Undeclared::Referred(rows, name));
        }
        let mut domains = held.confined();
        let said = domains.find(|(domain, of)| {
            let preset = of.filling().and_then(|own| match own {
                Filling::Written(_, written) => Some(written),
                Filling::Number(_) | Filling::Next(_) | Filling::Uuid(_) | Filling::Computed(_) => {
                    None
                }
            });
            let mut written = of.checks().iter().map(Check::written).chain(preset);
            held.domains().goes_by(domain, &self.name)
                && written.any(|written| quotes(written, label))
        });
        if let Some((domain, _)) = said {
            return Err(Undeclared::Confined(domain.clone()));
        }
        let is_of = |table: &Name, column: &Name| {
            let owner = held.column_called(table, column);
            let found = owner.and_then(|(rows, property)| held.table(rows)?.column(property));
            let of = found.and_then(Column::enumerated);
            of.is_some_and(|of| of.is_same(&self.name))
        };
        let mut views = held
            .queries()
            .filter(|(_, view)| quotes(view.query(), label));
        let viewed = views.find(|(_, view)| {
            let mut types = view.types();
            let mut sources = view.sources();
            types.any(|of| of.is_same(&self.name))
                || sources.any(|(table, columns)| {
                    let mut columns = columns.iter();
                    columns.any(|(column, _)| is_of(table, column))
                })
        });
        viewed.map_or(Ok(()), |(name, _)| Err(Undeclared::Viewed(name.clone())))
    }
}

/// What `create` makes.
pub(super) fn made(create: &CreateType) -> Result<TableChange, Unmade> {
    let of = create.enumeration();
    Ok(TableChange::Enumerate(
        name(of.name())?,
        of.labels().to_vec(),
    ))
}

/// What `alter` makes.
pub(super) fn altered(alter: &AlterType, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let name = name(alter.name())?;
    let change = match alter.change() {
        TypeChange::Add {
            label,
            existing: there,
            place,
        } => {
            let place = match place {
                LabelPlace::Last => Place::Last,
                LabelPlace::Before(other) => Place::Before(other.clone()),
                LabelPlace::After(other) => Place::After(other.clone()),
                _ => return Err(refused("this place of a label").into()),
            };
            Change::Add(label.clone(), place, existing(*there))
        }
        TypeChange::RenameLabel { label, to } => Change::Reword([label.clone(), to.clone()]),
        TypeChange::Rename(now) => Change::Rename(beside(&name, now, catalog)?),
        TypeChange::Cast => Change::Cast,
        TypeChange::Move(to) => {
            let there = catalog.enumerated(&name).map(|(name, _)| name.clone());
            let there = there.ok_or(Undeclared::NoType(name))?;
            return Ok(TableChange::Rename(moved(Subject::Type(there), to)?));
        }
        _ => return Err(refused("this change of a type").into()),
    };
    Ok(TableChange::Relabel(Relabelling { name, change }))
}

/// What `drop` drops with the type `name`.
pub(super) const fn dropped(name: Name, drop: &Dropped) -> TableChange {
    let dependents = dependents(drop.dependents());
    TableChange::Unenumerate(name, dependents, missing(drop.missing()))
}

#[cfg(test)]
mod tests {
    use crate::catalog::table::alteration::tests::{begun, defined, done};
    use crate::catalog::table::{Rows, Undeclared};
    use crate::{Catalog, Name, TableChange};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// `catalog` once `sql` is begun, which is of a domain, and of how many columns the rows
    /// are looked through then.
    fn confined(catalog: &Catalog, sql: &str) -> (Catalog, usize) {
        match defined(catalog, sql) {
            (TableChange::Confine(called, domain), named) => {
                (named.confine(&called, &domain).unwrap(), 0)
            }
            (TableChange::Relabel(change), named) => {
                let next = change.begun(&named).unwrap();
                let columns = change.columns(&next).len();
                (next, columns)
            }
            (change, _) => panic!("{change:?} is of no domain"),
        }
    }

    /// People, with an age of a domain and a size of another.
    fn people() -> (Catalog, Rows) {
        let domains = [
            "CREATE DOMAIN positive AS INTEGER CHECK (VALUE > 0)",
            "CREATE DOMAIN small AS positive CHECK (VALUE < 10)",
            "CREATE DOMAIN size AS INTEGER NOT NULL",
        ];
        let catalog = domains
            .iter()
            .fold(Catalog::default(), |catalog, sql| confined(&catalog, sql).0);
        done(
            &catalog,
            "CREATE TABLE person (id INTEGER PRIMARY KEY, age positive, size size, few small)",
        )
    }

    #[test]
    fn rows_are_looked_through_only_for_what_a_domain_holds_back_anew() {
        let (people, _) = people();
        for (change, columns) in [
            ("positive SET DEFAULT 3", 0),
            ("positive DROP CONSTRAINT positive_check", 0),
            ("size DROP NOT NULL", 0),
            ("size SET NOT NULL", 0),
            ("positive ADD CHECK (VALUE < 90)", 2),
            ("positive SET NOT NULL", 2),
            ("small ADD CHECK (VALUE < 9)", 1),
        ] {
            let (_, looked) = confined(&people, &format!("ALTER DOMAIN {change}"));
            assert_eq!(looked, columns, "{change}");
        }
    }

    #[test]
    fn a_domain_goes_by_itself_and_by_what_it_is_one_of() {
        let (people, _) = people();
        let goes_by = |of: &str, by: &str| people.domains().goes_by(&name(of), &name(by));
        assert!(goes_by("positive", "POSITIVE") && goes_by("small", "positive"));
        assert!(!goes_by("size", "positive") && !goes_by("positive", "small"));
    }

    #[test]
    fn a_column_that_goes_by_what_a_domain_was_is_refused() {
        let (people, _) = people();
        let made = defined(&people, "CREATE TABLE other (age small)");
        let (TableChange::Make(rows, table, _), named) = made else {
            panic!("a table is made");
        };
        assert!(named.declare(rows, &table).is_ok());
        let (after, _) = confined(&named, "ALTER DOMAIN positive ADD CHECK (VALUE < 90)");
        assert_eq!(
            after.declare(rows, &table).map(|_| ()),
            Err(Undeclared::Busy(name("small")))
        );
    }

    #[test]
    fn a_default_of_a_column_of_a_domain_is_so_at_once() {
        let (people, _) = people();
        for sql in ["age SET DEFAULT 5", "age SET NOT NULL", "age DROP NOT NULL"] {
            let (after, rows) = begun(&people, &format!("ALTER TABLE person ALTER {sql}"));
            let after = after.unwrap();
            let is_settled = after.table(rows).unwrap().is_settled();
            assert_eq!(is_settled, !sql.ends_with("SET NOT NULL"), "{sql}");
        }
    }
}
