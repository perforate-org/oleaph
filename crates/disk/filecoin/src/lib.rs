//! Files kept on Filecoin, by a provider that proves to a chain every day that
//! it still has them.
//!
//! A file is a *piece* there, and is named by what it holds: see [`PieceCid`].

mod abi;
mod chain;
mod label;
mod piece;
mod provider;
mod refusal;
mod shelf;
mod signing;
mod site;

pub use chain::Network;
pub use piece::{NotAPiece, PieceCid};
pub use shelf::Filecoin;
pub use signing::{Address, Illegible, Signer};
pub use site::{Account, NotASite, NotAnAccount, Site};
