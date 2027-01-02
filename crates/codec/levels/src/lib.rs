//! How a cluster goes from one release of Oleaph to the next without a stop, and
//! back (`specs/levels/README.md`): a [`Level`] says how commands are read and
//! what they do, a [`Release`] knows two of them, and a [`Course`] says which
//! one the shards are on, and a [`Heading`] how that goes on.

mod course;
mod heading;
mod level;

pub use self::course::{Course, Release, Step};
pub use self::heading::{Heading, NoTurn, Pace, Turn};
pub use self::level::Level;
