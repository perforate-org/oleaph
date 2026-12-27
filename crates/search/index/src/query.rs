//! What a search asks for.

use crate::facts::Way;
use crate::filter::Filter;

/// A search for documents: by words, by a [`Filter`], or by both, in the order
/// of how well they match or of their fields, and how many there are of each
/// value of a field.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct Query {
    text: String,
    filter: Option<Filter>,
    orders: Vec<Order>,
    facets: Vec<String>,
    values: usize,
    skip: usize,
    most: usize,
    words: Telling,
}

/// Whether a search tells the words it looked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Telling {
    #[default]
    Nothing,
    Words,
}

/// A field that documents are put in order by, as its values compare.
///
/// Those of different kinds compare by kind, and an array by the value that
/// comes first. A document without the field comes after those that have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    field: String,
    way: Way,
}

impl Order {
    /// The least value of `field` first.
    #[must_use]
    pub fn ascending(field: impl Into<String>) -> Self {
        let (field, way) = (field.into(), Way::Up);
        Self { field, way }
    }

    /// The greatest value of `field` first.
    #[must_use]
    pub fn descending(field: impl Into<String>) -> Self {
        let (field, way) = (field.into(), Way::Down);
        Self { field, way }
    }

    pub(crate) fn field(&self) -> &str {
        &self.field
    }

    pub(crate) const fn way(&self) -> Way {
        self.way
    }
}

impl Query {
    /// The `most` documents that best match `text`; with no text but spaces,
    /// the first `most` of all.
    pub fn new(text: impl Into<String>, most: usize) -> Self {
        Self {
            text: text.into(),
            most,
            ..Self::default()
        }
    }

    /// The same, among the documents `filter` holds of, beside every other
    /// it was given before.
    pub fn among(self, filter: Filter) -> Self {
        let filter = Some(match self.filter {
            Some(before) => before.and(filter),
            None => filter,
        });
        Self { filter, ..self }
    }

    /// The same, in the order of the first of `orders`, then of the next
    /// where that is the same, and so on: of the documents that have the
    /// words, not of any that merely come near.
    pub fn ordered(self, orders: Vec<Order>) -> Self {
        Self { orders, ..self }
    }

    /// The same, with how many documents have each value of `fields`: of each
    /// the `most` commonest.
    pub fn counting(self, fields: Vec<String>, most: usize) -> Self {
        Self {
            facets: fields,
            values: most,
            ..self
        }
    }

    /// The same, from after the first `skip` documents on.
    pub fn after(self, skip: usize) -> Self {
        Self { skip, ..self }
    }

    /// The same, and [the words](crate::Found::words) it looked for.
    pub fn telling_words(self) -> Self {
        let words = Telling::Words;
        Self { words, ..self }
    }

    pub(crate) const fn telling(&self) -> Telling {
        self.words
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Whether it has no words to look for.
    pub(crate) fn is_wordless(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub(crate) const fn filter(&self) -> Option<&Filter> {
        self.filter.as_ref()
    }

    pub(crate) fn orders(&self) -> &[Order] {
        &self.orders
    }

    /// The fields whose values are counted, and how many of each are told.
    pub(crate) fn facets(&self) -> (&[String], usize) {
        (&self.facets, self.values)
    }

    /// How many documents it passes over and how many it then takes.
    pub(crate) const fn page(&self) -> (usize, usize) {
        (self.skip, self.most)
    }
}
