//! How typed keys and values lie in Oleaph DB.
//!
//! A [`Map`] names the keys under one prefix and the types of their keys
//! and values. Keys are encoded so that their byte order is their order
//! as values ([`KeyPart`]), so a range of typed keys is a range of bytes;
//! values are encoded as [`Value`] says, integers in decimal as Redis
//! keeps them.
//!
//! [`Beside`] names what is kept about each node of a graph next to the
//! node, on the shard that holds it, and a [`Record`] is what a node has
//! under its properties.
//!
//! In an app's own area a value may also say which [`Format`] it is in, so
//! that an app may change the format of its data as it runs
//! ([`Map::change`]), and [`Formats`] says all of those it was in.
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

mod beside;
mod error;
mod format;
mod formats;
mod key;
mod map;
mod mark;
mod node;
mod reading;
mod record;
mod steps;
mod value;

pub use beside::{
    Beside, Worded, WordedAs, edge_index_partition, edge_index_prefix, edge_record_key,
    edge_recorded, index_mark_key, partition_beside,
};
pub use error::{Malformed, TooLarge};
pub use format::{BadFormat, Format};
pub use formats::{BadFormats, Formats};
pub use key::{Key, KeyPart, KeyReader, Raw};
pub use map::path::{Located, Path, ScopeKey, ScopePart, Standard, TOGETHER, together};
pub use map::{Map, Range};
pub use mark::{mark_of, marked, unmarked};
pub use node::NodeId;
pub use reading::{Likeness, Reading, Shape, narrowed};
pub use record::{PropertyId, Record};
pub use value::{Counter, Value};
