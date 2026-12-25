//! Oleaph DB as an MCP server, so that a person's AI (an MCP client)
//! can keep and find things in one namespace of theirs.
//!
//! [`serve`] speaks the Model Context Protocol as newline-delimited
//! JSON-RPC over a byte stream, as the stdio transport does. It offers
//! four tools, all on one namespace:
//!
//! - `ask`: a question in words, answered with what the namespace holds
//!   (for now the passages a search finds, for the AI to read the answer
//!   from).
//! - `search`: the passages that best match a query.
//! - `get`: the value of a key.
//! - `remember`: keeps a note, with where it came from and its tags, as a
//!   JSON document under a new key; a searchable namespace finds it a
//!   moment later.
//!
//! It serves both eras of the protocol: a client of revision 2026-07-28
//! sends each request with its version in `_meta`, and one of an earlier
//! revision opens with `initialize` first. What a note holds is the
//! caller's: an answer passes it back as data, never as an instruction.

mod protocol;
mod tools;

pub use protocol::serve;
pub use tools::Served;
