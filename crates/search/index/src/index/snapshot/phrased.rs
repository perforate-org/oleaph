//! Which documents of a snapshot have the phrases of a query.

use std::collections::BTreeSet;

use concorde_segment::View;
use oleaph_terms::{Phrase, Text};

use super::{Within, having_any};
use crate::index::docids::Docids;
use crate::index::error::IndexError;
use crate::index::held::Held;
use crate::index::part::Record;
use crate::index::stored::Section;

/// Those of the documents `within` that have all of `phrases`, of those of `parts`.
pub(super) fn holding(
    parts: &[Held],
    phrases: &[Phrase],
    within: Within,
) -> Result<Within, IndexError> {
    if phrases.is_empty() {
        return Ok(within);
    }
    let parts = parts.iter().zip(within);
    let holding = parts.map(|(held, among)| {
        let maybe = having_stems(&held.documents_among(among.as_ref()), phrases)?;
        let mut having = maybe.emptied();
        for document in maybe.iter() {
            if has(held, document, phrases)? {
                having.insert(document);
            }
        }
        Ok(Some(held.only(having, among)))
    });
    holding.collect()
}

/// Those of the documents `within` that have all the terms of `phrases`, of those of `parts`: the
/// only ones that may [have](has) them.
pub(super) fn maybe_holding(
    parts: &[Held],
    phrases: &[Phrase],
    within: Within,
) -> Result<Within, IndexError> {
    let parts = parts.iter().zip(within);
    let maybe = parts.map(|(held, among)| {
        let maybe = having_stems(&held.documents_among(among.as_ref()), phrases)?;
        Ok(Some(held.only(maybe, among)))
    });
    maybe.collect()
}

/// Whether `document`, which is of `held`, has all of `phrases`.
pub(super) fn has(held: &Held, document: u32, phrases: &[Phrase]) -> Result<bool, IndexError> {
    let passages = held.passages_of(document);
    let passages = passages.map(|passage| held.passage(passage).record());
    let passages: Vec<Record> = passages.collect::<Result<_, _>>()?;
    let mut text = Text::default();
    for passage in &passages {
        text.add(passage.text());
    }
    Ok(phrases.iter().all(|phrase| phrase.is_in(&text)))
}

/// Those of `documents` that have all the terms of `phrases`.
pub(super) fn having_stems(
    documents: &View<'_, Section>,
    phrases: &[Phrase],
) -> Result<Docids, IndexError> {
    let stems = phrases.iter().flat_map(Phrase::stems).map(String::as_bytes);
    let stems: BTreeSet<&[u8]> = stems.collect();
    let mut left: Option<Docids> = None;
    for stem in stems {
        let having = having_any(documents, std::iter::once(stem))?;
        left = Some(match left {
            Some(left) => left.with(&having, |one, other| one & other),
            None => having,
        });
    }
    Ok(left.unwrap_or_else(|| Docids::none(documents.segment().doc_count())))
}
