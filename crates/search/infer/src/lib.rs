//! The models an Oleaph DB node holds as files.
//!
//! Unlike a canister, a node can keep a model beside its data and run it
//! natively. A model is named by the SHA-256 of its file ([`ModelFile`]):
//! the node reads the file, checks the digest and only then parses it, so
//! every replica that answers with a model answers with the same one.
//!
//! The first model is the text embedder (`bekko-embedding-v1-a8m`, INT8,
//! 384 dimensions) in the `GLEVEMB1` image glev publishes: the tokenizer
//! and the weight pack behind one header. [`Embedder`] turns text into a
//! unit [`Embedding`] for vector search, and, when the image carries the
//! late-interaction head, into a [`Query`] and stored [`LateVectors`] that
//! [`Embedder::rerank`] scores against each other (`MaxSim`), the cheap
//! stage of `ask` before a judge model reads the candidates.
//!
//! The second is the reranker (`hs-rerank-1`, INT8, 8 layers), in the same
//! kind of image: [`Reranker`] reads a question and a passage together, on
//! the CPU, and scores how well the passage answers.

mod digest;
mod embedder;
mod model;
mod reranker;

pub use digest::{Digest, MalformedDigest};
pub use embedder::{EmbedError, Embedder, Embedding, LateVectors, Query};
pub use model::{LoadError, ModelFile};
pub use reranker::{RerankError, Reranker};
