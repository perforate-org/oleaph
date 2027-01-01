//! How Oleaph's searches read texts and queries.
//!
//! A word is known by its stem, without the accents of Latin letters, and
//! Chinese, Japanese and Korean by pairs of characters ([`units`]). Words in
//! double quotes are a [`Phrase`], which a text has just so or not at all
//! ([`Quoted`]). [`Words`] are those that a search looked for, to mark in a text
//! or to cut an excerpt by.
//!
//! An index of texts reads them by this, and so does whoever shows what it
//! found, with no index at hand.

mod analyze;
mod phrase;
mod words;

pub use analyze::{READING, Unit, is_cjk, stem, units};
pub use phrase::{Phrase, Quoted, Text};
pub use words::{Common, Marked, Piece, Words};
