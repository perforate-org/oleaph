//! Requests and answers that are signed on their own.
//!
//! A client that opens connections to the members of a committee knows whom it
//! talks to by the key each connection was opened with. One that speaks no more
//! than HTTP, as a web page or a program at the edge of a network, reaches them
//! through a node that passes on what both say, and that it does not trust. So
//! each request is a letter that the client signed, and each answer is signed
//! by the member that gave it:
//!
//! ```text
//! client --- a bag of letters, one POST ---> node ---> each member
//!        <-- each answer as it comes -------      <---
//! ```
//!
//! The node can keep a letter or an answer back, as the network can. It can
//! change neither, nor give an old answer to a new letter: an answer is to the
//! letter it names, and no two letters are the same. It does read both, as the
//! members do. The boundary nodes of the Internet Computer stand between
//! browsers and replicas in the same way.
//!
//! - [`Mail`] is how a client reaches nodes so. What it asks at one moment goes
//!   out as one [`Bag`], signed once, so that asking four members costs one
//!   round trip, one signature and one request.
//! - [`Desk`] is the member's side: it opens a letter, and signs the answer.
//! - Whatever lies between carries bytes: a [`Bag`] says for whom each letter
//!   is, by the principal of the member's transport key.

mod bag;
mod letter;
mod mail;

pub use bag::{BadBag, Bag, Carried, Delivery};
pub use letter::{Desk, Opened, Refused};
pub use mail::{Carrier, Coming, Mail};
