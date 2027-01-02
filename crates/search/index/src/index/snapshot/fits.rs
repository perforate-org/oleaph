//! How well the documents of a snapshot go with some words, as a number to
//! compare and compute with.

use std::collections::BTreeSet;

use oleaph_terms::{Phrase, Quoted};

use super::phrased::{has, maybe_holding};
use super::{Scope, Scored, Section, Snapshot, Spot, View, Within, lexical};
use crate::filter::Filter;
use crate::index::asked::Asked;
use crate::index::error::IndexError;
use crate::index::fuse;

/// How many texts are looked at for phrases at first, at least.
const LOOKED_AT: usize = 64;

/// Which documents to tell of how well they go with some words.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_enums, reason = "some are known or none")]
pub enum Among<'a> {
    /// Those at these keys.
    These(&'a BTreeSet<&'a [u8]>),
    /// So many that go with them best.
    Best(usize),
}

/// Of which documents it is as if there were no others.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::exhaustive_enums, reason = "there is no other way to say")]
pub enum Counting<'a> {
    /// All.
    All,
    /// Those at these keys.
    These(&'a BTreeSet<&'a [u8]>),
    /// Those that this is true of.
    Where(&'a Filter),
    /// Those at these keys that this is true of.
    Both(&'a BTreeSet<&'a [u8]>, &'a Filter),
}

impl Counting<'_> {
    /// What of each part of `snapshot` they are.
    pub(super) fn within(self, snapshot: &Snapshot) -> Result<Within, IndexError> {
        match self {
            Self::All => snapshot.within(Scope::Everything),
            Self::These(keys) => at(snapshot, keys),
            Self::Where(filter) => snapshot.within(Scope::Matching(filter)),
            Self::Both(keys, filter) => {
                let parts = snapshot.parts.iter();
                let both = parts.map(|held| held.at_matching(keys, filter).map(Some));
                both.collect()
            }
        }
    }
}

/// The documents at `keys`.
fn at(snapshot: &Snapshot, keys: &BTreeSet<&[u8]>) -> Result<Within, IndexError> {
    let parts = snapshot.parts.iter();
    parts.map(|held| held.at(keys).map(Some)).collect()
}

/// See [`crate::Glimpse::fits`].
pub(in crate::index) fn fits(
    snapshot: &Snapshot,
    words: &str,
    among: Among<'_>,
    counted: Counting<'_>,
) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
    let counted = counted.within(snapshot)?;
    let words = Quoted::of(words);
    let (these, most) = match among {
        Among::Best(most) => (snapshot.within(Scope::Everything)?, most),
        Among::These(keys) => (at(snapshot, keys)?, keys.len()),
    };
    let these = if words.phrases().is_empty() {
        these
    } else {
        maybe_holding(&snapshot.parts, words.phrases(), these)?
    };
    let parts = || snapshot.each(&counted);
    let documents = parts()
        .zip(&these)
        .map(|((held, those), these)| held.documents_counting(these.as_ref(), those));
    let documents: Vec<View<'_, Section>> = documents.collect();
    // Which words a character stands for is for all documents to say.
    let all = parts().map(|(held, those)| held.documents_counting(None, those));
    let asked = Asked::exactly(&words, &all.collect::<Vec<_>>())?;
    let found = with_phrases(snapshot, words.phrases(), most, |wanted| {
        Ok(lexical(&documents, &asked, wanted)?)
    })?;
    let found = found.into_iter();
    Ok(found
        .map(|(spot, score)| (spot.key, fuse::unscaled(score)))
        .collect())
}

/// The `most` best with all of `phrases` of what `best` tells: as many as it
/// is asked for, the best first. The texts are looked at in that order, and no
/// more of them than it takes: every other one may have common words.
fn with_phrases(
    snapshot: &Snapshot,
    phrases: &[Phrase],
    most: usize,
    best: impl Fn(usize) -> Result<Vec<Scored<Spot>>, IndexError>,
) -> Result<Vec<Scored<Spot>>, IndexError> {
    if phrases.is_empty() {
        return best(most);
    }
    let is_one = |spot: &Spot| {
        let held = snapshot.parts.get(spot.part);
        held.map_or(Ok(false), |held| has(held, spot.docid, phrases))
    };
    let mut having = Vec::new();
    let mut seen = 0;
    let rounds = std::iter::successors(Some(most.max(LOOKED_AT)), |wanted| wanted.checked_mul(4));
    for wanted in rounds {
        let told = best(wanted)?;
        let count = told.len();
        let left = most.saturating_sub(having.len());
        let those = told.into_iter().skip(seen).filter_map(|found| {
            let is_one = is_one(&found.0);
            is_one.map(|is_one| is_one.then_some(found)).transpose()
        });
        having.extend(those.take(left).collect::<Result<Vec<_>, _>>()?);
        // Not as many as there might be are all there are.
        if having.len() == most || count < wanted {
            return Ok(having);
        }
        seen = count;
    }
    // No index has as many texts as the last round asks for.
    Ok(Vec::new())
}
