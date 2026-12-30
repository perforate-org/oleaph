//! Queries that SQL reads as if they were tables.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use super::Undeclared;
use crate::catalog::name::Name;

/// A query that is kept by a name: a view, or what fills a table.
///
/// A view has no rows of its own: whoever reads it asks the query, and sees by it what
/// they would see without. The rows of a table are what the query said when it was asked
/// last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Virtual {
    serves: Serves,
    query: Box<str>,
    /// What its columns are called, each once.
    columns: Vec<Name>,
    /// The tables and views that the query names, as it names them.
    sources: BTreeMap<Name, Vec<(Name, Regard)>>,
    /// The enumerated types that the query names.
    types: BTreeSet<Name>,
    /// The version of the catalog that it came with.
    since: u64,
}

/// What a query is kept for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Serves {
    /// To be asked by whoever reads its name.
    Readers,
    /// To fill the table of its name.
    Table,
}

/// What a query has to do with a column of a table that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Regard {
    /// It may read it.
    Read,
    /// It does not, but the column was there when the query was written, and it
    /// means what it did then.
    Passed,
}

/// What becomes of a view that is there when one is to have its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Instead {
    /// It stays, and the new one does not come.
    Stays,
    /// The new one takes its place.
    Goes,
}

const READ: u8 = 0;
const PASSED: u8 = 1;

impl Regard {
    const fn tag(self) -> u8 {
        match self {
            Self::Read => READ,
            Self::Passed => PASSED,
        }
    }

    const fn of(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            READ => Ok(Self::Read),
            PASSED => Ok(Self::Passed),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Virtual {
    /// That of `query`, whose columns are called `columns`, each something else.
    pub(crate) fn new(
        query: &str,
        columns: Vec<Name>,
        sources: BTreeMap<Name, Vec<(Name, Regard)>>,
    ) -> Self {
        Self {
            serves: Serves::Readers,
            query: query.into(),
            columns,
            sources,
            types: BTreeSet::new(),
            since: 0,
        }
    }

    /// It, whose query names the enumerated types `types`.
    pub(crate) fn typed(self, types: BTreeSet<Name>) -> Self {
        Self { types, ..self }
    }

    /// It, as what fills the table of its name: that says what the columns are.
    pub(crate) fn filling(self) -> Self {
        Self {
            serves: Serves::Table,
            columns: Vec::new(),
            ..self
        }
    }

    /// It, for whoever reads it as a view with these `columns`.
    pub(crate) fn reading(self, columns: Vec<Name>) -> Self {
        Self {
            serves: Serves::Readers,
            columns,
            ..self
        }
    }

    /// The enumerated types that the query names.
    pub(crate) fn types(&self) -> impl Iterator<Item = &Name> {
        self.types.iter()
    }

    /// The query, as it was written.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// What its columns are called.
    #[must_use]
    pub fn columns(&self) -> &[Name] {
        &self.columns
    }

    /// The version of the catalog that it came with: no other has it.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }

    /// What the query names, as it does, and what it knows of the columns of
    /// each.
    pub fn sources(&self) -> impl Iterator<Item = (&Name, &[(Name, Regard)])> {
        let sources = self.sources.iter();
        sources.map(|(name, columns)| (name, columns.as_slice()))
    }

    /// Whether the query may read `column` of the table called `table`, or that
    /// table at all.
    pub(crate) fn reads(&self, table: &Name, column: Option<&Name>) -> bool {
        let mut named = self.sources.iter().filter(|(name, _)| name.is_same(table));
        named.any(|(_, columns)| {
            column.is_none_or(|column| columns.contains(&(column.clone(), Regard::Read)))
        })
    }
}

/// The views of a space, by name, and what fills its tables. No two names differ in
/// case alone, and none reads itself, also not by way of others.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Virtuals(BTreeMap<Name, Virtual>);

impl Virtuals {
    /// Each view with its name.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        let all = self.0.iter();
        all.filter(|(_, view)| view.serves == Serves::Readers)
    }

    /// Each query with the name of what it is of.
    pub(crate) fn queries(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        self.0.iter()
    }

    /// The view that is called `name`, whatever the case of its ASCII letters.
    pub(crate) fn get(&self, name: &Name) -> Option<(&Name, &Virtual)> {
        self.named(name)
            .filter(|(_, view)| view.serves == Serves::Readers)
    }

    /// What fills the table that is called `name`, if a query does.
    pub(crate) fn filling(&self, name: &Name) -> Option<&Virtual> {
        let (_, view) = self.named(name)?;
        (view.serves == Serves::Table).then_some(view)
    }

    fn named(&self, name: &Name) -> Option<(&Name, &Virtual)> {
        let exact = self.0.get_key_value(name);
        exact.or_else(|| self.0.iter().find(|(other, _)| other.is_same(name)))
    }

    /// The first that reads `column` of what is called `table`, or that at all.
    pub(crate) fn reader(&self, table: &Name, column: Option<&Name>) -> Option<&Name> {
        let mut readers = self.0.iter().filter(|(_, view)| view.reads(table, column));
        readers.next().map(|(name, _)| name)
    }

    /// The first that names the enumerated type called `name`.
    pub(crate) fn typed_by(&self, name: &Name) -> Option<&Name> {
        let mut views = self.0.iter();
        let found = views.find(|(_, view)| view.types().any(|of| of.is_same(name)));
        found.map(|(view, _)| view)
    }

    /// The views that a query reads which names `names`, also by way of others.
    pub(crate) fn read_by(&self, names: impl IntoIterator<Item = Name>) -> Self {
        self.reached(names, |view| view.serves == Serves::Readers)
    }

    /// Those of which `is_reached` holds that `names` name, or one of them does.
    fn reached(
        &self,
        names: impl IntoIterator<Item = Name>,
        is_reached: impl Fn(&Virtual) -> bool,
    ) -> Self {
        let mut read = Self::default();
        let mut left: Vec<_> = names.into_iter().collect();
        while let Some(name) = left.pop() {
            if let Some((name, view)) = self.named(&name)
                && is_reached(view)
                && read.0.insert(name.clone(), view.clone()).is_none()
            {
                left.extend(view.sources.keys().cloned());
            }
        }
        read
    }

    /// These and `view`, called `name`, of the catalog of `version`. One that it
    /// takes the place of leaves its name and its version to it.
    ///
    /// # Errors
    ///
    /// [`Undeclared::ViewExists`] unless that one goes, [`Undeclared::Reshaped`]
    /// when that has other columns, and [`Undeclared::Endless`].
    pub(crate) fn with(
        &self,
        (name, view): (&Name, &Virtual),
        instead: Instead,
        version: u64,
    ) -> Result<Self, Undeclared> {
        let there = self.get(name);
        if let Some((there, _)) = there.filter(|_| instead == Instead::Stays) {
            return Err(Undeclared::ViewExists(there.clone()));
        }
        if there.is_some_and(|(_, before)| !view.columns.starts_with(&before.columns)) {
            return Err(Undeclared::Reshaped(name.clone()));
        }
        let (name, since) = there.map_or((name, version), |(there, before)| (there, before.since));
        let read = self.reached(view.sources.keys().cloned(), |_| true);
        let mut readers = read.0.values().chain([view]);
        if readers.any(|reader| reader.reads(name, None)) {
            return Err(Undeclared::Endless(name.clone()));
        }
        let view = Virtual {
            since,
            ..view.clone()
        };
        let mut next = self.clone();
        let _before = next.0.insert(name.clone(), view);
        Ok(next)
    }

    /// These, where the one called `name` is called `now`.
    pub(crate) fn recalled(&self, name: &Name, now: &Name) -> Self {
        let mut next = self.clone();
        if let Some(view) = next.0.remove(name) {
            let _none = next.0.insert(now.clone(), view);
        }
        next
    }

    /// These without the one called `name`, and without those that read it, also
    /// by way of others.
    pub(crate) fn without(&self, name: &Name) -> Self {
        let mut next = self.clone();
        let mut left = vec![name.clone()];
        while let Some(gone) = left.pop() {
            let _gone = next.0.remove(&gone);
            let readers = next.0.iter().filter(|(_, view)| view.reads(&gone, None));
            left.extend(readers.map(|(reader, _)| reader.clone()));
        }
        next
    }

    /// Those of which each reads only what `is_there`, a table and a column of
    /// it, or a view that is left itself, and names only what `is_type`.
    pub(crate) fn only(
        &self,
        is_there: impl Fn(&Name, Option<&Name>) -> bool,
        is_type: impl Fn(&Name) -> bool,
    ) -> Self {
        let mut left = self.clone();
        let is_told = |view: &Virtual| view.types().all(&is_type);
        left.0.retain(|name, view| {
            is_told(view) && (view.serves == Serves::Readers || is_there(name, None))
        });
        let lost = |among: &Self| {
            let is_left = |source: &Name| among.get(source).is_some();
            let mut lost = among.0.iter().filter(|(_, view)| {
                let mut sources = view.sources();
                !sources.all(|of| is_left(of.0) || is_whole(of, &is_there))
            });
            lost.next().map(|(name, _)| name.clone())
        };
        // Each time there is one fewer.
        while let Some(name) = lost(&left) {
            let _gone = left.0.remove(&name);
        }
        left
    }

    /// Appends `count u32 | (name | serves u8 | since u64 | query | columns | types |
    /// sources)*`, the names ascending. The columns and the types are `count u32 |
    /// name*`, the sources
    /// `count u32 | (name | count u32 | (name | regard u8)*)*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, view) in &self.0 {
            name.encode(out)?;
            out.push(match view.serves {
                Serves::Readers => 0,
                Serves::Table => 1,
            });
            out.extend_from_slice(&view.since.to_le_bytes());
            put_bytes(out, view.query.as_bytes())?;
            put_count(out, view.columns.len())?;
            for column in &view.columns {
                column.encode(out)?;
            }
            put_count(out, view.types.len())?;
            view.types().try_for_each(|of| of.encode(out))?;
            put_count(out, view.sources.len())?;
            let mut sources = view.sources();
            sources.try_for_each(|source| put_source(out, source))?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut views = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            if views.named(&name).is_some() {
                return Err(DecodeError::Invalid);
            }
            let _none = views.0.insert(name, view(reader)?);
        }
        Ok(views)
    }
}

/// Whether `is_there` says so of the table `source` and of all that is read of it.
fn is_whole(
    (source, columns): (&Name, &[(Name, Regard)]),
    is_there: impl Fn(&Name, Option<&Name>) -> bool,
) -> bool {
    let mut read = columns.iter().filter(|(_, how)| *how == Regard::Read);
    is_there(source, None) && read.all(|(column, _)| is_there(source, Some(column)))
}

/// Appends `source`, one that a view names, with what it knows of its columns.
fn put_source(
    out: &mut Vec<u8>,
    (source, columns): (&Name, &[(Name, Regard)]),
) -> std::io::Result<()> {
    source.encode(out)?;
    put_count(out, columns.len())?;
    for (column, regard) in columns {
        column.encode(out)?;
        out.push(regard.tag());
    }
    Ok(())
}

/// What [`Virtuals::encode`] appended after the name of a view.
fn view(reader: &mut Reader<'_>) -> Result<Virtual, DecodeError> {
    let serves = match reader.read()? {
        0 => Serves::Readers,
        1 => Serves::Table,
        other => return Err(DecodeError::Tag(other)),
    };
    let since = reader.read()?;
    let query = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    let columns = 0..reader.read::<u32>()?;
    let columns = columns
        .map(|_| Name::decode(reader))
        .collect::<Result<_, _>>()?;
    let types = 0..reader.read::<u32>()?;
    let types = types
        .map(|_| Name::decode(reader))
        .collect::<Result<_, _>>()?;
    let mut sources = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let source = Name::decode(reader)?;
        let known = 0..reader.read::<u32>()?;
        let known = known.map(|_| Ok((Name::decode(reader)?, Regard::of(reader.read()?)?)));
        let _before = sources.insert(source, known.collect::<Result<_, DecodeError>>()?);
    }
    Ok(Virtual {
        serves,
        query: query.into(),
        columns,
        sources,
        types,
        since,
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Instead, Regard, Serves, Virtual, Virtuals};
    use crate::catalog::name::Name;
    use crate::catalog::table::Undeclared;
    use oleaph_codec::Reader;

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    /// A view of one column that reads `a` of each of `sources`, and passes `b`.
    fn of(sources: &[&str]) -> Virtual {
        let columns = vec![(name("a"), Regard::Read), (name("b"), Regard::Passed)];
        let sources = sources.iter().map(|source| (name(source), columns.clone()));
        Virtual::new("SELECT a FROM …", vec![name("a")], sources.collect())
    }

    /// Views that are made one after another, each of what is beside its name.
    fn made(views: &[(&str, &[&str])]) -> Virtuals {
        let mut all = Virtuals::default();
        for (version, (called, sources)) in (1..).zip(views) {
            let view = (&name(called), &of(sources));
            all = all.with(view, Instead::Stays, version).unwrap();
        }
        all
    }

    fn names(views: &Virtuals) -> Vec<&str> {
        views.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// `v` of a table, `w` of that, and `x` of another table.
    fn chain() -> Virtuals {
        made(&[("v", &["t"]), ("w", &["V", "u"]), ("x", &["u"])])
    }

    #[test]
    fn a_view_is_found_whatever_the_case_of_its_letters() {
        let views = made(&[("Orders", &["t"])]);
        for asked in ["Orders", "orders", "ORDERS"] {
            let (found, view) = views.get(&name(asked)).unwrap();
            assert_eq!((found.as_str(), view.since()), ("Orders", 1), "{asked}");
        }
        assert!(views.get(&name("order")).is_none());
    }

    #[test]
    fn who_reads_a_column_is_told_from_who_only_knows_of_it() {
        let views = chain();
        let reader = |table, column: Option<&str>| {
            let column = column.map(name);
            views
                .reader(&name(table), column.as_ref())
                .map(Name::as_str)
        };
        assert_eq!(reader("t", None), Some("v"));
        assert_eq!(reader("T", Some("a")), Some("v"));
        assert_eq!(reader("t", Some("b")), None);
        assert_eq!(reader("v", None), Some("w"));
        assert_eq!(reader("x", None), None);
    }

    #[test]
    fn what_a_view_reads_comes_along_and_who_reads_it_goes_along() {
        let views = chain();
        let read = |of: &str| views.read_by([name(of)]);
        assert_eq!(names(&read("w")), ["v", "w"]);
        assert_eq!(names(&read("v")), ["v"]);
        assert_eq!(names(&read("t")), Vec::<&str>::new());
        assert_eq!(names(&views.without(&name("t"))), ["x"]);
        assert_eq!(names(&views.without(&name("w"))), ["v", "x"]);
        assert_eq!(names(&views.without(&name("u"))), ["v"]);
    }

    #[test]
    fn a_view_is_left_while_all_that_it_reads_is() {
        let views = chain();
        let left = |gone: (&str, Option<&str>)| {
            let gone = (name(gone.0), gone.1.map(name));
            let is_gone = |table: &Name, column: Option<&Name>| {
                *table == gone.0 && (gone.1.is_none() || column == gone.1.as_ref())
            };
            let is_view = |table: &Name| ["v", "V", "w", "x"].contains(&table.as_str());
            let is_there =
                |table: &Name, column: Option<&Name>| !is_view(table) && !is_gone(table, column);
            let left = views.only(is_there, |_| true);
            names(&left).join(" ")
        };
        assert_eq!(left(("z", None)), "v w x");
        assert_eq!(left(("t", None)), "x");
        assert_eq!(left(("t", Some("a"))), "x");
        assert_eq!(left(("t", Some("b"))), "v w x");
        assert_eq!(left(("u", None)), "v");
        // One that fills a table goes with that.
        let mut kept = views;
        kept.0.get_mut(&name("x")).unwrap().serves = Serves::Table;
        let is_kept = |left: &Virtuals| left.0.contains_key(&name("x"));
        assert!(is_kept(&kept.only(|_, _| true, |_| true)));
        let is_there = |table: &Name, _: Option<&Name>| *table != name("x");
        assert!(!is_kept(&kept.only(is_there, |_| true)));
    }

    #[test]
    fn a_view_that_takes_the_place_of_another_is_known_as_that_was() {
        let views = chain();
        let there = (&name("V"), &of(&["u"]));
        let stays = views.with(there, Instead::Stays, 9);
        assert_eq!(stays, Err(Undeclared::ViewExists(name("v"))));
        let next = views.with(there, Instead::Goes, 9).unwrap();
        assert_eq!(names(&next), ["v", "w", "x"]);
        let (_, view) = next.get(&name("v")).unwrap();
        assert_eq!((view.since(), view.reads(&name("u"), None)), (1, true));
        let mut other = of(&["u"]);
        other.columns = vec![name("b"), name("a")];
        let reshaped = views.with((&name("v"), &other), Instead::Goes, 9);
        assert_eq!(reshaped, Err(Undeclared::Reshaped(name("v"))));
        other.columns = vec![name("a"), name("b")];
        let wider = views.with((&name("v"), &other), Instead::Goes, 9);
        assert!(wider.is_ok(), "it has more columns after those");
    }

    #[test]
    fn no_view_reads_itself() {
        let views = chain();
        let endless = Err(Undeclared::Endless(name("v")));
        for sources in [["v"], ["w"], ["W"]] {
            let view = (&name("v"), &of(&sources));
            assert_eq!(views.with(view, Instead::Goes, 9), endless, "{sources:?}");
        }
        let itself = views.with((&name("y"), &of(&["Y"])), Instead::Stays, 9);
        assert_eq!(itself, Err(Undeclared::Endless(name("y"))));
    }

    #[test]
    fn two_views_whose_names_differ_in_case_alone_are_not_read() {
        let mut views = made(&[("v", &["t"])]);
        let _none = views.0.insert(name("V"), of(&["t"]));
        let mut bytes = Vec::new();
        views.encode(&mut bytes).unwrap();
        assert!(Virtuals::decode(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn what_fills_a_table_is_no_view_and_stands_in_the_way_as_one_does() {
        let views = chain();
        let filling = of(&["w"]).filling();
        assert!(filling.columns().is_empty());
        let views = views.with((&name("m"), &filling), Instead::Stays, 9);
        let views = views.unwrap();
        let views = views.with((&name("n"), &of(&["M"])), Instead::Stays, 10);
        let views = views.unwrap();
        assert_eq!(names(&views), ["n", "v", "w", "x"]);
        assert!(views.get(&name("m")).is_none());
        assert_eq!(views.filling(&name("M")).unwrap().since(), 9);
        assert!(views.filling(&name("w")).is_none());
        assert_eq!(views.queries().count(), 5);
        assert_eq!(views.reader(&name("w"), None), Some(&name("m")));
        // Whoever reads the table does not ask its query.
        assert_eq!(names(&views.read_by([name("n")])), ["n"]);
        assert_eq!(names(&views.without(&name("w"))), ["v", "x"]);
        let endless = views.with((&name("t"), &of(&["n"]).filling()), Instead::Stays, 11);
        assert_eq!(endless, Err(Undeclared::Endless(name("t"))));
        let again = of(&["w"]).filling().reading(vec![name("a")]);
        assert_eq!(again, of(&["w"]));
        // It is left while its table is, too.
        let tables = |gone: &'static str| {
            move |table: &Name, _: Option<&Name>| {
                let table = table.as_str().to_ascii_lowercase();
                table != gone && ["m", "t", "u"].contains(&&*table)
            }
        };
        assert_eq!(views.only(tables(""), |_| true), views);
        assert_eq!(names(&views.only(tables("m"), |_| true)), ["v", "w", "x"]);
    }

    proptest! {
        #[test]
        fn views_are_read_as_they_were_written(
            views in prop::collection::btree_map(
                "[a-z]{1,4}",
                (
                    ".{0,20}",
                    prop::collection::vec("[a-z]{1,3}", 0..4),
                    prop::collection::btree_map(
                        "[a-z]{1,3}",
                        prop::collection::vec(("[a-z]{1,3}", any::<bool>()), 0..3),
                        0..3,
                    ),
                    any::<(u64, bool)>(),
                ),
                0..4,
            ),
        ) {
            let views = views.into_iter().map(|(called, (query, columns, sources, more))| {
                let (since, is_filling) = more;
                let serves = if is_filling { Serves::Table } else { Serves::Readers };
                let sources = sources.into_iter().map(|(source, known)| {
                    let regard = |is_read| if is_read { Regard::Read } else { Regard::Passed };
                    let known = known.into_iter();
                    let known = known.map(|(column, is_read)| (name(&column), regard(is_read)));
                    (name(&source), known.collect())
                });
                let columns = columns.iter().map(|column| name(column)).collect();
                let view = Virtual::new(&query, columns, sources.collect());
                let view = Virtual { serves, since, ..view };
                (name(&called), view)
            });
            let views = Virtuals(views.collect());
            let mut bytes = Vec::new();
            views.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Virtuals::decode(&mut reader).unwrap(), views);
            prop_assert!(reader.finish().is_ok());
            for end in 0..bytes.len() {
                prop_assert!(Virtuals::decode(&mut Reader::new(&bytes[..end])).is_err());
            }
        }
    }
}
