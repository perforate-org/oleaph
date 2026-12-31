//! Enumerated types as statements declare them, change them and drop them.

use leaph_sql::schema::{AlterType, CreateType, Dropped, LabelPlace, TypeChange};

use super::conditions::again;
use super::renames::moved;
use super::{TableChange, Unmade, beside, column, dependents, existing, missing, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::alteration::renaming;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::{Column, Rows, Undeclared};
use crate::parsed::indexing::Otherwise;
use crate::parsed::views::quotes;

/// What an enumerated type is to become.
///
/// Rows keep the text of a label. So one that is to be another is there beside
/// that until no row has it.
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
}

/// Where a label is among the others.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Last,
    Before(String),
    After(String),
}

impl Relabelling {
    /// What to do when it has the label that it is to have as well.
    #[must_use]
    pub const fn otherwise(&self) -> Otherwise {
        match self.change {
            Change::Add(_, _, otherwise) => otherwise,
            Change::Reword(_) | Change::Rename(_) | Change::Cast => Otherwise::Fails,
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
            Change::Rename(now) => renaming::retitled(held, &self.name, now),
            Change::Cast => self.labels(held).map(|_| held.clone()),
        }
    }

    /// What is to become of columns in `held`, which is after [`Self::begun`], for
    /// their rows to have what they are to have, each with the rows of its table.
    #[must_use]
    pub fn columns(&self, held: &Catalog) -> Vec<(Rows, Alteration)> {
        let Change::Reword(labels) = &self.change else {
            return Vec::new();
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
        renaming::relabelled(held, (&self.name, labels), again)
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
        renaming::relabelled(held, (&self.name, labels), again)
    }

    /// Nothing, unless a clause of `held` that goes by the type, or a view that
    /// does, says `label`.
    fn is_unsaid(&self, held: &Catalog, label: &str) -> Result<(), Undeclared> {
        let mut clauses = renaming::told_by(held, &self.name);
        let says = clauses.find(|(.., one)| quotes(one.written(), label));
        if let Some((rows, name, _)) = says {
            return Err(Undeclared::Referred(rows, name));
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
