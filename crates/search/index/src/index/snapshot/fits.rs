//! How well the documents of a snapshot go with some words, as a number to
//! compare and compute with.

use std::collections::BTreeSet;

use super::{Scope, Section, Snapshot, View, Within, lexical};
use crate::filter::Filter;
use crate::index::asked::Asked;
use crate::index::error::IndexError;
use crate::index::fuse;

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
}

/// See [`crate::index::Index::fits`].
pub(in crate::index) fn fits(
    snapshot: &Snapshot,
    words: &str,
    among: Among<'_>,
    counted: Counting<'_>,
) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
    let at = |keys| -> Result<Within, IndexError> {
        let parts = snapshot.parts.iter();
        parts.map(|held| held.at(keys).map(Some)).collect()
    };
    let counted = match counted {
        Counting::All => snapshot.within(Scope::Everything)?,
        Counting::These(keys) => at(keys)?,
        Counting::Where(filter) => snapshot.within(Scope::Matching(filter))?,
    };
    let (these, most) = match among {
        Among::Best(most) => (snapshot.within(Scope::Everything)?, most),
        Among::These(keys) => (at(keys)?, keys.len()),
    };
    let parts = || snapshot.each(&counted);
    let documents = parts()
        .zip(&these)
        .map(|((held, those), these)| held.documents_counting(these.as_ref(), those));
    let documents: Vec<View<'_, Section>> = documents.collect();
    // Which words a character stands for is for all documents to say.
    let all = parts().map(|(held, those)| held.documents_counting(None, those));
    let asked = Asked::exactly(words, &all.collect::<Vec<_>>())?;
    let found = lexical(&documents, &asked, most)?.into_iter();
    Ok(found
        .map(|(spot, score)| (spot.key, fuse::unscaled(score)))
        .collect())
}
