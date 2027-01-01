//! The search index an Oleaph DB replica keeps beside its key-value state.
//!
//! The index is derived data, outside consensus: each replica builds its own
//! from the values it applied, at its own pace, and says how far it got with
//! a watermark ([`Index::watermark`]), the newest [`Version`] whose changes
//! it holds. Two replicas at the same watermark hold the same passages and
//! the same lexical index; nothing here needs to be deterministic beyond
//! that, so a replica may embed on as many threads as it has.
//!
//! A document is a value: its text is the value itself when it is UTF-8,
//! or the strings of a JSON object or array, one paragraph each. The text
//! is cut into passages ([`MAX_PASSAGE_CHARS`] characters at most, at
//! sentence ends where it can). Words are indexed by document, for BM25 to
//! rank whole documents, and by passage, to find the one to show, in
//! concorde segments; and, when the index has an [`Embedder`], each passage
//! has its embedding and late-interaction vectors, which [`Index::embed`]
//! adds later, as the model is slow. [`Index::search`] ranks by both, fuses
//! the scores and reranks by late interaction.
//!
//! [`Index::search_reranked`] goes on from there: a [`Reader`] reads the best
//! of what was found beside the question, on the CPU, and ranks them by how
//! well each answers it. Slower, and better.
//!
//! A word is indexed by its stem, without the accents of Latin letters, and
//! Chinese, Japanese and Korean by pairs of characters. What a JSON object
//! is called, the strings in its `title`, `name`, `headline` or `subject`,
//! counts beside its whole text. A search also looks for the words that the
//! query's last word starts, as it may still be typed, and for those that
//! an unknown or rare word was likely mistyped for. Words in double quotes are a
//! phrase, which every document found has just so.
//!
//! The numbers, booleans and short strings in the fields of a JSON object
//! are its facts, kept by value beside the words, and a search may keep to
//! the documents a [`Filter`] on them holds of, put them in order by them and
//! count the documents that have each ([`Index::find`]). It tells the
//! [`Words`] it looked for too, to mark in a text or to cut an excerpt by. One
//! may also be of the keys of a span alone, and tell nothing of what the index
//! holds beside them ([`Index::search_alone`]).
//!
//! Whoever knows what of a document is its text and what its facts says so by a
//! [`Document`] instead.
//!
//! [`Version`]: oleaph_storage::Version
//! [`Embedder`]: oleaph_infer::Embedder

mod facts;
mod filter;
mod found;
mod index;
mod passage;
mod query;
mod reader;
mod text;

pub use facts::MAX_FACT_BYTES;
pub use filter::{BadFilter, Filter, MAX_FILTER_BYTES, Misread, Unordered, read_filter};
pub use found::{Facet, Found, Hit};
pub use index::{
    Among, Applied, Counting, Embedded, Encoder, Glimpse, Index, IndexError, Measure, Probe,
};
pub use oleaph_terms::{Marked, Piece, Words};
pub use passage::MAX_PASSAGE_CHARS;
pub use query::{Order, Query};
pub use reader::{Reader, Unread};
pub use text::Document;
