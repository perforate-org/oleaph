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
//! sentence ends where it can), and each passage is indexed twice: its
//! words for BM25 in concorde segments, and, when the index has an
//! [`Embedder`], its embedding and late-interaction vectors, which
//! [`Index::embed`] adds later, as the model is slow. [`Index::search`] ranks
//! by both, fuses the scores and reranks by late interaction.
//!
//! The numbers, booleans and short strings in the fields of a JSON object
//! are its facts, kept by value beside the words, and a search may keep to
//! the documents a [`Filter`] on them holds of ([`Index::search_where`]).
//!
//! [`Version`]: oleaph_storage::Version
//! [`Embedder`]: oleaph_infer::Embedder

mod analyze;
mod facts;
mod filter;
mod index;
mod passage;
mod text;

pub use facts::MAX_FACT_BYTES;
pub use filter::{Filter, Unordered};
pub use index::{Applied, Embedded, Encoder, Hit, Index, IndexError};
pub use passage::MAX_PASSAGE_CHARS;
