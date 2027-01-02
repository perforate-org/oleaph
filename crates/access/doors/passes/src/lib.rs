//! What a client shows to say who it is, where all that it can hand over is
//! a password.
//!
//! - A [`Pass`] is a text that a key signed, for one space and a while. A
//!   server keeps nothing of it, and any node checks it by itself.
//! - [`Passwords`] are good until the file that lists them no longer does,
//!   for programs that are told one once and never again. Only their digests
//!   are kept.

mod pass;
mod passwords;

pub use pass::{Invalid, MOST_AHEAD, Pass};
pub use passwords::{Digest, Password, Passwords, Unreadable, access};
