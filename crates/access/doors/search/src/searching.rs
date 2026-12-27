//! What the body of a search says.

use oleaph_index::{BadFilter, Order, Query, read_filter};
use serde::Deserialize;

use crate::showing::Showing;

/// How many documents a search answers with, at most, unless it says.
pub(crate) const DEFAULT_LIMIT: usize = 20;
/// The most documents one search answers with.
pub(crate) const MOST: usize = 100;
/// How far into what there is to find a search goes: what it answers with is
/// among so many of the first.
pub(crate) const DEEPEST: usize = 10_000;
/// The most fields documents are put in order by.
const MOST_SORTS: usize = 8;
/// The most fields whose values one search counts.
const MOST_FACETS: usize = 32;
/// How many values of a field a search tells of, at most, unless it says.
const DEFAULT_FACET_LIMIT: usize = 100;
/// The most values of a field one search tells of.
const MOST_FACET_LIMIT: usize = 1000;
/// The most fields one search shows whole, and the most it shows excerpts of.
const MOST_SHOWN: usize = 32;
/// How many characters an excerpt has, at most, unless the search says: two
/// lines of text.
const DEFAULT_SNIPPET_LENGTH: u32 = 160;
/// The most characters of an excerpt.
const MOST_SNIPPET_LENGTH: u32 = 1000;

/// The body of a search.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Searching {
    #[serde(default)]
    q: String,
    #[serde(default = "Searching::limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
    filter: Option<String>,
    #[serde(default)]
    sort: Vec<String>,
    #[serde(default)]
    facets: Vec<String>,
    #[serde(default = "Searching::facet_limit")]
    facet_limit: usize,
    #[serde(default)]
    highlight: Vec<String>,
    #[serde(default)]
    snippet: Vec<String>,
    #[serde(default = "Searching::snippet_length")]
    snippet_length: u32,
}

/// Why the body of a search asks for none.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unsearched {
    #[error("limit is at most {MOST}")]
    Limit,
    #[error("offset and limit together are at most {DEEPEST}")]
    Deep,
    #[error("filter, {0}")]
    Filter(#[from] BadFilter),
    #[error("sort holds fields with a direction, as price:asc or price:desc, not {0:?}")]
    Sort(String),
    #[error("sort holds at most {MOST_SORTS} fields")]
    Sorts,
    #[error("facets holds at most {MOST_FACETS} fields")]
    Facets,
    #[error("facet_limit is at most {MOST_FACET_LIMIT}")]
    FacetLimit,
    #[error("highlight and snippet hold at most {MOST_SHOWN} fields each")]
    Shown,
    #[error("snippet_length is at most {MOST_SNIPPET_LENGTH}")]
    SnippetLength,
}

impl Searching {
    const fn limit() -> usize {
        DEFAULT_LIMIT
    }

    const fn facet_limit() -> usize {
        DEFAULT_FACET_LIMIT
    }

    const fn snippet_length() -> u32 {
        DEFAULT_SNIPPET_LENGTH
    }

    /// The search it asks for, and what to show of what is found.
    pub(crate) fn read(self) -> Result<(Query, Option<Showing>), Unsearched> {
        let deep = self.offset.saturating_add(self.limit) > DEEPEST;
        for (is_past, unsearched) in [
            (self.limit > MOST, Unsearched::Limit),
            (deep, Unsearched::Deep),
            (self.sort.len() > MOST_SORTS, Unsearched::Sorts),
            (self.facets.len() > MOST_FACETS, Unsearched::Facets),
            (self.facet_limit > MOST_FACET_LIMIT, Unsearched::FacetLimit),
            (self.highlight.len() > MOST_SHOWN, Unsearched::Shown),
            (self.snippet.len() > MOST_SHOWN, Unsearched::Shown),
            (
                self.snippet_length > MOST_SNIPPET_LENGTH,
                Unsearched::SnippetLength,
            ),
        ] {
            if is_past {
                return Err(unsearched);
            }
        }
        let orders = self.sort.iter().map(|sort| order(sort));
        let showing = Showing::new(self.highlight, (self.snippet, self.snippet_length));
        let mut query = Query::new(self.q, self.limit)
            .after(self.offset)
            .ordered(orders.collect::<Result<_, _>>()?)
            .counting(self.facets, self.facet_limit);
        if let Some(filter) = self.filter {
            query = query.among(read_filter(&filter)?);
        }
        if showing.is_some() {
            query = query.telling_words();
        }
        Ok((query, showing))
    }
}

/// The order `sort` names: a field and which way, with a colon between.
fn order(sort: &str) -> Result<Order, Unsearched> {
    match sort.rsplit_once(':') {
        Some((field, "asc")) => Ok(Order::ascending(field)),
        Some((field, "desc")) => Ok(Order::descending(field)),
        _ => Err(Unsearched::Sort(sort.to_owned())),
    }
}
