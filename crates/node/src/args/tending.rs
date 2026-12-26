//! Moving copies between places and reading them back, as the command line
//! says it.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use oleaph_keeper::Files;
use oleaph_objects::PlaceName;

use crate::args::keeping::Listed;
use crate::args::{UsageError, read};

/// Between which places copies are carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carrying {
    places: Listed,
    from: PlaceName,
    to: PlaceName,
}

impl Carrying {
    /// Reads the arguments after `carry`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let places = args.next().ok_or(UsageError::Missing("<places>"))?;
        let (mut from, mut to) = (None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "from" => from = Some(place("from", &mut args)?),
                "to" => to = Some(place("to", &mut args)?),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            places: Listed::new(places.into()),
            from: from.ok_or(UsageError::Missing("from"))?,
            to: to.ok_or(UsageError::Missing("to"))?,
        })
    }

    /// The files of the place they are carried from, and of that they are
    /// carried to.
    ///
    /// # Errors
    ///
    /// When the places do not read, one is not among them, or both are one.
    pub fn open(&self) -> io::Result<(Files, Files)> {
        let mut places = self.places.open()?;
        let from = taken(&mut places, &self.from)?;
        Ok((from, taken(&mut places, &self.to)?))
    }
}

/// Which places are read back, and whether they mend each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checking {
    places: Listed,
    /// All of them, if empty.
    at: BTreeSet<PlaceName>,
    mending: Mending,
}

/// What is done about a file that is not as it was put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mending {
    /// It is told.
    Told,
    /// It is put again, as another of the places has it.
    Mends,
}

impl Checking {
    /// Reads the arguments after `check`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let places = args.next().ok_or(UsageError::Missing("<places>"))?;
        let (mut at, mut mending) = (BTreeSet::new(), Mending::Told);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "at" => at.extend([place("at", &mut args)?]),
                "--mend" => mending = Mending::Mends,
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            places: Listed::new(PathBuf::from(places)),
            at,
            mending,
        })
    }

    /// The files of each place to read back, with those of the places that
    /// mend it.
    ///
    /// # Errors
    ///
    /// When the places do not read, or one is not among them.
    pub fn open(&self) -> io::Result<Vec<(Files, Vec<Files>)>> {
        let places = self.places.open()?;
        let mut at = self.at.clone();
        if at.is_empty() {
            at.extend(places.iter().map(|files| files.name().clone()));
        }
        let each = at.iter().map(|name| {
            let mut others = places.clone();
            let files = taken(&mut others, name)?;
            match self.mending {
                Mending::Told => others.clear(),
                Mending::Mends => {}
            }
            Ok((files, others))
        });
        each.collect()
    }
}

/// The place that follows `word`.
fn place(
    word: &'static str,
    args: &mut impl Iterator<Item = String>,
) -> Result<PlaceName, UsageError> {
    let place = args.next().ok_or(UsageError::Missing(word))?;
    read(word, &place, |name| name.parse().ok())
}

/// Takes the files of the place `name` out of `places`.
fn taken(places: &mut Vec<Files>, name: &PlaceName) -> io::Result<Files> {
    let mut found = places.extract_if(.., |files| files.name() == name);
    let files = found.next();
    files.ok_or_else(|| io::Error::other(format!("there is no other place named {name}")))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oleaph_keeper::Files;

    use super::{Carrying, Checking};
    use crate::args::UsageError;

    /// A file that names the places `a`, `b` and `c`.
    fn list(dir: &Path) -> String {
        let list = dir.join("places");
        let line = |name| format!("{name} {}\n", dir.join(name).display());
        std::fs::write(&list, ["a", "b", "c"].map(line).concat()).unwrap();
        list.to_str().unwrap().to_owned()
    }

    fn args<'a>(list: &'a str, line: &'a str) -> impl Iterator<Item = String> + 'a {
        let words = line.split_whitespace();
        std::iter::once(list).chain(words).map(str::to_owned)
    }

    #[test]
    fn copies_are_carried_between_two_places() {
        let dir = tempfile::tempdir().unwrap();
        let list = list(dir.path());
        let carry = |line| Carrying::parse(args(&list, line));
        let (from, to) = carry("from c to a").unwrap().open().unwrap();
        assert_eq!(from.name().to_string(), "c");
        assert_eq!(to.name().to_string(), "a");
        for unknown in ["from a to a", "from d to a", "from a to d"] {
            let opened = carry(unknown).unwrap().open();
            let told = opened.unwrap_err().to_string();
            assert!(told.starts_with("there is no other place"), "{told}");
        }
        assert_eq!(carry("from a"), Err(UsageError::Missing("to")));
        assert_eq!(carry("to a"), Err(UsageError::Missing("from")));
        for wrong in ["from", "from a to", "from A to b", "a to b"] {
            assert!(carry(wrong).is_err(), "{wrong}");
        }
        assert!(Carrying::parse(std::iter::empty()).is_err());
    }

    #[test]
    fn places_are_read_back_alone_unless_they_are_to_mend_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let list = list(dir.path());
        let check = |line| Checking::parse(args(&list, line));
        let shown = |line| {
            let name = |files: &Files| files.name().to_string();
            let places = check(line).unwrap().open().unwrap().into_iter();
            let places = places.map(|(files, others)| {
                let others: String = others.iter().map(name).collect();
                format!("{}:{others}", name(&files))
            });
            places.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(shown(""), "a: b: c:");
        assert_eq!(shown("--mend"), "a:bc b:ac c:ab");
        assert_eq!(shown("at c at b"), "b: c:");
        assert_eq!(shown("--mend at b"), "b:ac");
        assert!(check("at d").unwrap().open().is_err());
        for wrong in ["at", "b", "at B"] {
            assert!(check(wrong).is_err(), "{wrong}");
        }
        assert!(Checking::parse(std::iter::empty()).is_err());
    }
}
