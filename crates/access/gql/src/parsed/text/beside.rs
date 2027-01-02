//! The views and the enumerated types that only one text knows of.

use std::collections::BTreeMap;
use std::io;

use leaph_gql::ast::Enumeration;
use leaph_sql::View;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::lent::Lent;

/// Queries that are read by names, and types, which nothing else in the space knows of:
/// most texts have none.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Beside(Option<Box<Known>>);

/// Some of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Known {
    views: BTreeMap<Name, Shown>,
    /// The labels of each type.
    types: BTreeMap<Name, Vec<String>>,
    /// The functions, and more types.
    lent: Option<Lent>,
}

/// A query, and what the columns of its rows are called.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Shown {
    query: String,
    columns: Vec<String>,
}

impl Beside {
    /// These, and `query` by the name `name`, whose rows have these `columns`.
    pub(super) fn with(mut self, name: Name, query: String, columns: Vec<String>) -> Self {
        let known = self.0.get_or_insert_default();
        let _before = known.views.insert(name, Shown { query, columns });
        self
    }

    /// These, and `of` by its name.
    pub(super) fn knowing(mut self, of: &Enumeration) -> Self {
        if let Ok(name) = Name::new(of.name()) {
            let known = self.0.get_or_insert_default();
            let _before = known.types.insert(name, of.labels().to_vec());
        }
        self
    }

    /// These, and what is `lent`.
    pub(super) fn borrowing(mut self, lent: Lent) -> Self {
        if !lent.is_empty() {
            self.0.get_or_insert_default().lent = Some(lent);
        }
        self
    }

    /// What is lent to the text, as a catalog.
    pub(crate) fn lent(&self) -> Option<&Catalog> {
        Some(self.0.as_ref()?.lent.as_ref()?.catalog())
    }

    /// Whether there are none.
    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Whether one is called `name`.
    pub(crate) fn has(&self, name: &Name) -> bool {
        let known = self.0.as_ref();
        known.is_some_and(|known| known.views.contains_key(name) || known.types.contains_key(name))
    }

    /// The query that is called `name`.
    pub(crate) fn view(&self, name: &Name) -> Option<View> {
        let shown = self.0.as_ref()?.views.get(name)?;
        Some(View::new(shown.query.clone(), shown.columns.clone()))
    }

    /// The type that is called `name`.
    pub(crate) fn enumeration(&self, name: &Name) -> Option<Enumeration> {
        let labels = self.0.as_ref()?.types.get(name)?;
        Some(Enumeration::new(name.to_string(), labels.clone()))
    }

    /// Appends `views | types | is_lent u8 | lent?`, each of the first two
    /// `count u32 | (name | …)*`: of a view its query and its
    /// columns, and of a type its labels, all of which are `count u32 | text*`.
    /// Nothing is of none.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let Some(known) = &self.0 else {
            return Ok(());
        };
        put_count(out, known.views.len())?;
        for (name, shown) in &known.views {
            name.encode(out)?;
            put_bytes(out, shown.query.as_bytes())?;
            put_texts(out, &shown.columns)?;
        }
        put_count(out, known.types.len())?;
        for (name, labels) in &known.types {
            name.encode(out)?;
            put_texts(out, labels)?;
        }
        out.push(u8::from(known.lent.is_some()));
        known
            .lent
            .iter()
            .try_for_each(|lent| put_bytes(out, lent.bytes()))
    }

    /// Reads what [`Self::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut known = Known::default();
        for _ in 0..reader.read::<u32>()? {
            let (name, query) = (Name::decode(reader)?, text(reader)?);
            let columns = texts(reader)?;
            let _before = known.views.insert(name, Shown { query, columns });
        }
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            let _before = known.types.insert(name, texts(reader)?);
        }
        known.lent = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Lent::decode(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self(Some(Box::new(known))))
    }
}

fn put_texts(out: &mut Vec<u8>, texts: &[String]) -> io::Result<()> {
    put_count(out, texts.len())?;
    let mut texts = texts.iter();
    texts.try_for_each(|text| put_bytes(out, text.as_bytes()))
}

fn texts(reader: &mut Reader<'_>) -> Result<Vec<String>, DecodeError> {
    (0..reader.read::<u32>()?).map(|_| text(reader)).collect()
}

fn text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Ok(text.to_owned())
}
