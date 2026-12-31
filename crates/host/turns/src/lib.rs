//! Whose turn it is, where many ask a node for more than it does at once.
//!
//! In the order they came, a crowd at one app would have everybody else wait
//! until all of the crowd had its answers. So a [`Gate`] has those who wait take turns:
//!
//! - **By app, and within an app by where a request comes from** ([`Whose`]).
//!   Whoever had least so far comes next, however many of its requests wait.
//! - **What counts is how long it took**, not how many there were, as one
//!   request may take a thousand times as long as another. That is known only
//!   once it is done. Until then it counts as much as the last of the app did.
//!   This is start-time fair queueing (Goyal, Vin and Cheng, SIGCOMM 1996), with
//!   what one took charged afterwards (as in Mace et al., "2DFQ", SIGCOMM
//!   2016, for requests of unknown cost).
//! - **Whoever has much under way leaves room to others**
//!   ([`Portion`](oleaph_shares::Portion)). What runs is not stopped, so
//!   without that, a short request would have to wait for one of the crowd's
//!   to end each time.
//!
//! Nobody is refused: who waits is told once its turn comes.

pub use self::gate::{Asked, Gate, Place};
pub use self::room::Room;
pub use self::whose::{Sender, Whose};

mod gate;
mod level;
mod line;
mod room;
mod whose;
