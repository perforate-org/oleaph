//! When rows are held against what they name, as a transaction says.

use leaph_sql::Heeded;

use super::Checked;
use crate::catalog::Catalog;
use crate::catalog::name::{Name, PUBLIC, Path};
use crate::catalog::table::Rows;

/// What a transaction says of when rows are held against what they name, as far
/// as that may wait.
#[derive(Debug, Clone)]
pub struct Timing {
    /// The references, each maybe with its schema; all of them where none is
    /// named.
    named: Option<Vec<(Option<String>, String)>>,
    path: Path,
    when: Heeded,
}

/// Why something cannot be told when to be held against.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Untimed {
    /// There is nothing of that name that rows keep to.
    #[error("constraint \"{0}\" does not exist")]
    Unknown(String),
    /// It never waits.
    #[error("constraint \"{0}\" is not deferrable")]
    Fixed(String),
}

/// A [`Timing`] by the names of some catalog.
#[derive(Debug, Clone)]
pub struct Timed {
    /// The references, each by its name in the table of those rows.
    which: Option<Vec<(Rows, Name)>>,
    when: Heeded,
}

impl Timing {
    /// Those that are `named`, a schema looked for in `path` where none is said,
    /// or all, are heeded `when` it says.
    #[must_use]
    pub const fn new(
        named: Option<Vec<(Option<String>, String)>>,
        path: Path,
        when: Heeded,
    ) -> Self {
        Self { named, path, when }
    }

    /// The same whatever the names are, if it names none.
    #[must_use]
    pub fn of_all(&self) -> Option<Timed> {
        let when = self.when;
        self.named.is_none().then_some(Timed { which: None, when })
    }

    /// It by the names in `catalog`.
    ///
    /// # Errors
    ///
    /// [`Untimed`].
    pub fn among(&self, catalog: &Catalog) -> Result<Timed, Untimed> {
        let named = self.named.as_ref().map(|named| {
            let each = named
                .iter()
                .map(|(schema, name)| self.found((schema.as_deref(), name), catalog));
            each.collect::<Result<Vec<_>, _>>()
        });
        Ok(Timed {
            which: named.transpose()?.map(|found| found.concat()),
            when: self.when,
        })
    }

    /// Those that are called `name`, all in one schema.
    fn found(
        &self,
        (schema, name): (Option<&str>, &str),
        catalog: &Catalog,
    ) -> Result<Vec<(Rows, Name)>, Untimed> {
        let unknown = || Untimed::Unknown(name.to_owned());
        let own = Name::new(name).map_err(|_| unknown())?;
        let schemas: Vec<_> = schema.map_or_else(
            || catalog.searched(&self.path).cloned().collect(),
            |said| Name::new(said).into_iter().collect(),
        );
        let mut found = schemas.iter().map(|searched| {
            let tables = catalog.each_table().filter(|(rows, table)| {
                let home = catalog.parts(&catalog.called(*rows)).0;
                table.keeps(&own)
                    && home.map_or_else(|| searched.as_str() == PUBLIC, |home| home == *searched)
            });
            tables.collect::<Vec<_>>()
        });
        let found = found.find(|tables| !tables.is_empty());
        let found = found.ok_or_else(unknown)?.into_iter().map(|(rows, table)| {
            let mut references = table.references().iter();
            let may_wait = references
                .any(|reference| *reference.name() == own && reference.checked() != Checked::Each);
            // What never waits is checked at once already.
            (may_wait || self.when == Heeded::Each)
                .then(|| (rows, own.clone()))
                .ok_or_else(|| Untimed::Fixed(name.to_owned()))
        });
        found.collect()
    }
}

impl Timed {
    /// When all that may wait is checked, if it says so of all.
    pub(crate) const fn of_all(&self) -> Option<Heeded> {
        match self.which {
            None => Some(self.when),
            Some(_) => None,
        }
    }

    /// When the reference called `name` of those `rows` is checked, if it names that.
    pub(crate) fn of(&self, rows: Rows, name: &Name) -> Option<Heeded> {
        let mut which = self.which.iter().flatten();
        which
            .any(|(of, named)| *of == rows && named == name)
            .then_some(self.when)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::catalog::table::tests::done;

    fn named(schema: Option<&str>, when: Heeded) -> Timing {
        let named = vec![(schema.map(str::to_owned), "theirs".to_owned())];
        Timing::new(Some(named), Path::default(), when)
    }

    #[test]
    fn only_what_names_none_is_told_without_a_catalog() {
        for when in [Heeded::Each, Heeded::Commit] {
            let all = Timing::new(None, Path::default(), when);
            assert_eq!(all.of_all().unwrap().of_all(), Some(when));
            assert!(named(None, when).of_all().is_none());
        }
    }

    #[test]
    fn a_constraint_is_looked_for_in_its_schema() {
        let mut catalog = Catalog::default();
        for schema in ["shop", "back"] {
            catalog = catalog.house(&Name::new(schema).unwrap()).unwrap();
        }
        let (catalog, _) = done(&catalog, "CREATE TABLE team (id INT PRIMARY KEY)");
        let seat = "CREATE TABLE shop.seat (id INT PRIMARY KEY, team INT, \
                    CONSTRAINT theirs FOREIGN KEY (team) REFERENCES team DEFERRABLE)";
        let (catalog, rows) = done(&catalog, seat);
        let theirs = Name::new("theirs").unwrap();
        let found = named(Some("shop"), Heeded::Commit).among(&catalog).unwrap();
        assert_eq!(found.of(rows, &theirs), Some(Heeded::Commit));
        for schema in [None, Some("back"), Some("public")] {
            let found = named(schema, Heeded::Commit).among(&catalog);
            assert_eq!(found.unwrap_err(), Untimed::Unknown("theirs".to_owned()));
        }
    }
}
