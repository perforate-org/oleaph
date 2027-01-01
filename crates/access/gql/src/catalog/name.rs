//! What a label or a property is called, and the schemas that such names are in.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use leaph_sql::catalog::name_parts;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

/// The most bytes a name takes.
const LONGEST: usize = 255;

/// A name of a label or a property: 1 to 255 bytes of text, as written.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(Box<str>);

/// The schema of whatever says none.
pub const PUBLIC: &str = "public";

/// The schema of what is there for one connection only.
pub const TEMPORARY: &str = "pg_temp";

/// What parts the name of a schema from that of what is in it.
const WITHIN: char = '.';

/// Text that is no name: empty, or longer than 255 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a name is 1 to 255 bytes long")]
#[non_exhaustive]
pub struct BadName;

impl Name {
    /// The name `text`.
    ///
    /// # Errors
    ///
    /// [`BadName`] when it is empty or too long.
    pub fn new(text: &str) -> Result<Self, BadName> {
        if (1..=LONGEST).contains(&text.len()) {
            Ok(Self(text.into()))
        } else {
            Err(BadName)
        }
    }

    /// What stands for a name where there is none for `number`.
    pub(super) fn numbered(number: u16) -> Self {
        Self(number.to_string().into())
    }

    /// Its text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name with its ASCII letters small, which it shares with those
    /// that SQL, where a name's case does not count, cannot tell from it.
    pub(super) fn folded(&self) -> Self {
        Self(self.0.to_ascii_lowercase().into())
    }

    /// Its first `most` bytes, or less where a character would be cut.
    pub(crate) fn begin(&self, most: usize) -> &str {
        let mut ends = (0..=most).rev();
        ends.find_map(|end| self.0.get(..end)).unwrap_or_default()
    }

    /// What `own` is called as a whole in the schema that is called this.
    ///
    /// # Errors
    ///
    /// [`BadName`] when they are too long together.
    pub(crate) fn over(&self, own: &str) -> Result<Self, BadName> {
        if *self.0 == *PUBLIC {
            Self::new(own)
        } else {
            Self::new(&format!("{self}{WITHIN}{own}"))
        }
    }

    /// Whether `other` is what something in the schema that is called this is called
    /// as a whole.
    pub(super) fn has_within(&self, other: &Self) -> bool {
        let parts = other.0.split_once(WITHIN);
        parts.is_some_and(|(schema, own)| schema.eq_ignore_ascii_case(&self.0) && !own.is_empty())
    }

    /// The name of its schema, if it says one, and its own in that.
    #[must_use]
    pub fn halves(&self) -> (Option<&str>, &str) {
        let parts = self.0.split_once(WITHIN);
        parts.map_or((None, &self.0), |(schema, own)| (Some(schema), own))
    }

    /// Whether it can be that of a schema: what is in it is told apart by the first
    /// point of a whole name.
    pub(crate) fn is_of_one(&self) -> bool {
        !self.0.contains(WITHIN)
    }

    /// Whether SQL cannot tell it from `other`.
    pub(crate) const fn is_same(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    /// Appends its text.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, self.0.as_bytes())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        Self::new(text).map_err(|_| DecodeError::Invalid)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Name {
    type Err = BadName;

    fn from_str(text: &str) -> Result<Self, BadName> {
        Self::new(text)
    }
}

/// The schemas that a graph has beside [`PUBLIC`].
///
/// Whatever is in one is called `schema.name` as a whole: that is its label where
/// it has one, so a query in GQL finds it by that as well. A name that begins with
/// none of these is in [`PUBLIC`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Schemas(BTreeMap<Name, Schema>);

/// One of them. It goes by its name with small letters.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Schema {
    called: Name,
    /// The version of the catalog that had it first, which tells it from one of the
    /// same name that is gone.
    since: u64,
}

impl Schemas {
    /// Each, with the version of the catalog that had it first.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&Name, u64)> {
        let all = self.0.values();
        all.map(|schema| (&schema.called, schema.since))
    }

    /// How the one that is called `name`, whatever the case of its ASCII letters,
    /// is written.
    pub(super) fn called(&self, name: &Name) -> Option<&Name> {
        let found = self.0.get(&name.folded());
        found.map(|schema| &schema.called)
    }

    /// The whole name that `text` says as SQL writes it, maybe with its schema.
    pub(super) fn spoken(&self, text: &str) -> Option<Name> {
        match name_parts(text)?.as_slice() {
            [name] => Name::new(name).ok(),
            [schema, name] if schema == PUBLIC => Name::new(name).ok(),
            [schema, name] => self.called(&Name::new(schema).ok()?)?.over(name).ok(),
            _ => None,
        }
    }

    /// The schema that what is called `name` is in, unless that is [`PUBLIC`], and
    /// what it is called there.
    pub(super) fn home_of<'n>(&self, name: &'n Name) -> (Option<&Name>, &'n str) {
        let whole = name.as_str();
        let parts = whole.split_once(WITHIN).filter(|_| !self.0.is_empty());
        let found = parts.and_then(|(schema, own)| {
            let schema = self.called(&Name::new(schema).ok()?)?;
            (!own.is_empty()).then_some((Some(schema), own))
        });
        found.unwrap_or((None, whole))
    }

    /// The two of [`Self::home_of`], each by itself.
    pub(super) fn parts(&self, name: &Name) -> (Option<Name>, Name) {
        let (schema, own) = self.home_of(name);
        (schema.cloned(), Name(own.into()))
    }

    /// `own`, as the name of something in the schema that `other` is in.
    ///
    /// # Errors
    ///
    /// [`BadName`] when they are too long together.
    pub(super) fn beside(&self, other: &Name, own: &str) -> Result<Name, BadName> {
        let (schema, _) = self.home_of(other);
        schema.map_or_else(|| Name::new(own), |schema| schema.over(own))
    }

    /// Those that `is_told` of.
    pub(super) fn only(&self, is_told: impl Fn(&Name) -> bool) -> Self {
        let told = self.0.iter().filter(|(_, schema)| is_told(&schema.called));
        let told = told.map(|(name, schema)| (name.clone(), schema.clone()));
        Self(told.collect())
    }

    /// These, and one called `name`, whose first catalog is of version `since`;
    /// `None` when it is there.
    pub(super) fn with(&self, name: &Name, since: u64) -> Option<Self> {
        let mut next = self.clone();
        let called = name.clone();
        let before = next.0.insert(name.folded(), Schema { called, since });
        before.is_none().then_some(next)
    }

    /// These, but for the one called `name`; `None` when it is not there.
    pub(super) fn without(&self, name: &Name) -> Option<Self> {
        let mut next = self.clone();
        next.0.remove(&name.folded()).map(|_| next)
    }

    /// These, of which the one called `name` is called `now`; `None` when it is not
    /// there.
    pub(super) fn recalled(&self, name: &Name, now: &Name) -> Option<Self> {
        let mut next = self.clone();
        let schema = next.0.remove(&name.folded())?;
        let called = now.clone();
        let _none = next.0.insert(now.folded(), Schema { called, ..schema });
        Some(next)
    }

    /// Appends `count u32 | (name | since u64)*`, in the order of their names with
    /// small letters.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for schema in self.0.values() {
            schema.called.encode(out)?;
            out.extend_from_slice(&schema.since.to_le_bytes());
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut schemas = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let called = Name::decode(reader)?;
            let since = reader.read()?;
            let by = called.folded();
            if schemas
                .0
                .last_key_value()
                .is_some_and(|(last, _)| *last >= by)
            {
                return Err(DecodeError::Invalid);
            }
            let _none = schemas.0.insert(by, Schema { called, since });
        }
        Ok(schemas)
    }
}

/// The schemas in which a statement looks for a name that does not say its own, one
/// after another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Path(Vec<Name>);

impl Default for Path {
    /// [`PUBLIC`] alone.
    fn default() -> Self {
        Self(vec![Name(PUBLIC.into())])
    }
}

impl Path {
    /// Those that `setting`, which is what `search_path` is set to, names. The one
    /// that would be called as the user, `"$user"`, is not looked in.
    #[must_use]
    pub fn of(setting: &str) -> Self {
        let names = setting.split(',').filter_map(|name| {
            let name = name.trim();
            let bare = name
                .strip_prefix('"')
                .and_then(|name| name.strip_suffix('"'));
            let name = bare.map_or_else(|| name.to_ascii_lowercase(), str::to_owned);
            Name::new(&name).ok().filter(|_| name != "$user")
        });
        Self(names.collect())
    }

    /// Them, after `schema`.
    pub(crate) fn after(mut self, schema: Name) -> Self {
        self.0.insert(0, schema);
        self
    }

    /// Their names, those of which there is none among them.
    pub fn names(&self) -> impl Iterator<Item = &Name> {
        self.0.iter()
    }

    /// All that are there where `schemas` are declared, which `current_schemas` tells.
    pub(super) fn found<'p>(&'p self, schemas: &'p Schemas) -> impl Iterator<Item = &'p Name> {
        self.names().filter_map(|name| {
            let is_own = [PUBLIC, "pg_catalog", "information_schema"].contains(&name.as_str());
            if is_own {
                Some(name)
            } else {
                schemas.called(name)
            }
        })
    }

    /// Appends `count u32 | name*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|name| name.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let names = (0..reader.read::<u32>()?).map(|_| Name::decode(reader));
        names.collect::<Result<_, _>>().map(Self)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{BadName, Name, Path, Schemas};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    #[test]
    fn a_name_is_short_text() {
        let name: Name = "Person".parse().unwrap();
        assert_eq!(
            (name.as_str(), name.to_string().as_str()),
            ("Person", "Person")
        );
        assert_eq!(name.folded().as_str(), "person");
        assert!(Name::new(&"n".repeat(255)).is_ok(), "the longest");
        assert_eq!(Name::new(&"n".repeat(256)), Err(BadName));
        assert_eq!(Name::new(""), Err(BadName));
    }

    /// Those of `texts`, each a version later than the one before.
    fn schemas(texts: &[&str]) -> Schemas {
        let numbered = texts.iter().zip(1..);
        numbered.fold(Schemas::default(), |all, (text, since)| {
            all.with(&name(text), since).unwrap()
        })
    }

    #[test]
    fn a_name_is_in_the_schema_that_it_begins_with() {
        let all = schemas(&["shop", "Back"]);
        for (whole, schema, own) in [
            ("item", None, "item"),
            ("shop.item", Some("shop"), "item"),
            ("SHOP.item", Some("shop"), "item"),
            ("back.a.b", Some("Back"), "a.b"),
            ("other.item", None, "other.item"),
            (".item", None, ".item"),
            ("shop.", None, "shop."),
        ] {
            let whole = name(whole);
            let (home, rest) = all.home_of(&whole);
            assert_eq!((home.map(Name::as_str), rest), (schema, own), "{whole}");
            let beside = all.beside(&whole, "it").unwrap();
            let expected = schema.map_or_else(|| "it".to_owned(), |schema| format!("{schema}.it"));
            assert_eq!(beside.as_str(), expected);
        }
        assert_eq!(
            all.beside(&name("shop.item"), &"n".repeat(251)),
            Err(BadName)
        );
        assert_eq!(name("public").over("t"), Ok(name("t")));
        assert!(name("shop").is_of_one() && !name("a.b").is_of_one());
    }

    #[test]
    fn a_schema_is_there_once_and_until_it_goes() {
        let all = schemas(&["shop", "Back"]);
        let told = |some: &Schemas| -> Vec<_> {
            let told = some.iter().map(|(name, since)| (name.to_string(), since));
            told.collect()
        };
        assert_eq!(told(&all), [("Back".to_owned(), 2), ("shop".to_owned(), 1)]);
        assert_eq!(all.with(&name("SHOP"), 3), None);
        assert_eq!(all.without(&name("other")), None);
        assert_eq!(all.recalled(&name("other"), &name("it")), None);
        let left = all.without(&name("back")).unwrap();
        assert_eq!(told(&left), [("shop".to_owned(), 1)]);
        let other = left.recalled(&name("shop"), &name("Store")).unwrap();
        assert_eq!(told(&other), [("Store".to_owned(), 1)]);
        assert_eq!(other.called(&name("store")), Some(&name("Store")));
    }

    #[test]
    fn schemas_come_back_from_their_bytes_in_their_order() {
        let all = schemas(&["shop", "Back"]);
        let mut bytes = Vec::new();
        all.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Schemas::decode(&mut reader), Ok(all));
        reader.finish().unwrap();
        let mut twice = 2_u32.to_le_bytes().to_vec();
        for _ in 0..2 {
            name("shop").encode(&mut twice).unwrap();
            twice.extend_from_slice(&[0; 8]);
        }
        let read = Schemas::decode(&mut Reader::new(&twice));
        assert_eq!(read, Err(DecodeError::Invalid));
    }

    #[test]
    fn a_path_names_the_schemas_to_look_in() {
        for (setting, names) in [
            ("\"$user\", public", vec!["public"]),
            ("Shop, \"Back\" ,PUBLIC", vec!["shop", "Back", "public"]),
            ("", vec![]),
            ("\"\"", vec![]),
        ] {
            let path = Path::of(setting);
            let told: Vec<_> = path.names().map(Name::as_str).collect();
            assert_eq!(told, names, "{setting}");
            let mut bytes = Vec::new();
            path.encode(&mut bytes).unwrap();
            assert_eq!(Path::decode(&mut Reader::new(&bytes)), Ok(path));
        }
        assert_eq!(Path::default(), Path::of("public"));
    }
}
