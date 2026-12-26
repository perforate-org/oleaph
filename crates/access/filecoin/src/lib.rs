//! Files kept on Filecoin, by a provider that proves to a chain every day that
//! it still has them.
//!
//! A file is a *piece* there, and is named by what it holds: see [`PieceCid`].

mod abi;
mod piece;
mod signing;

pub use piece::{NotAPiece, PieceCid};
pub use signing::{Address, Illegible, Signer};
