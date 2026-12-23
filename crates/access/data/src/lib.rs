//! How typed keys and values lie in OleaphDB.
//!
//! A [`Map`] names the keys under one prefix and the types of their keys
//! and values. Keys are encoded so that their byte order is their order
//! as values ([`KeyPart`]), so a range of typed keys is a range of bytes;
//! values are encoded as [`Value`] says, integers in decimal as Redis
//! keeps them.
//!
//! The layout is the same wherever a map is read: through a client
//! (`oleaph-sdk`) or inside a Wasm procedure (`oleaph-procedure`), so a
//! procedure sees what a client wrote. This crate depends on nothing of
//! the database, so that a procedure built for Wasm can use it.
//!
//! ```
//! use oleaph_data::Map;
//!
//! let scores: Map<(String, u32), i64> = Map::named("scores");
//! let key = scores.key(&("alice".to_owned(), 1));
//! assert!(key.starts_with(scores.prefix()));
//! assert_eq!(scores.read_key(&key), Ok(("alice".to_owned(), 1)));
//! ```

mod error;
mod key;
mod map;
mod node;
mod value;

pub use error::Malformed;
pub use key::{Key, KeyPart, KeyReader, Raw};
pub use map::{Map, Range};
pub use node::NodeId;
pub use value::{Counter, Value};
