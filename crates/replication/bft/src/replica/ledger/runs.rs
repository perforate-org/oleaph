//! The calls of a shard's apps, from what has them made until they are done:
//! also those that await the answers to requests to the web, and those that wait
//! for them (`specs/payments/ledger.qnt`).
//!
//! A call that stops for an answer, or is in the way of one that did, changes
//! nothing and leaves no receipt: the ledger [keeps](Halted) it, and runs it
//! again at a height that has the answer, or when nothing is in its way.
//!
//! [`Halted`]: crate::replica::rules::apps::Halted

pub(super) use self::apart::AsksApart;
pub(super) use self::beginning::{Begins, Begun};
pub(super) use self::finishing::Finishes;
pub(super) use self::handing::{Received, Tells, first_timer};

mod apart;
mod beginning;
mod finishing;
mod handing;
