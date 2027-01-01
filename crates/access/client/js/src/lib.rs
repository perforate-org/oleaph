//! What a client stands on where JavaScript runs it as WebAssembly, in a page,
//! a worker at the edge or Node.js: [`Wall`] is its clock and runs its tasks,
//! and [`Post`] has JavaScript send what goes to nodes.
//!
//! The client asks that its futures may move between threads. JavaScript's
//! values may not, and there is one thread alone, so each is wrapped with a
//! check that it stays there.

#![cfg(target_arch = "wasm32")]

mod post;
mod wall;

pub use post::Post;
pub use wall::Wall;
