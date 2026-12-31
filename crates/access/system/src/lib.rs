//! What `PostgreSQL`'s clients read of the tables that there are.
//!
//! `PostgreSQL` tells of itself in tables of its own, `pg_catalog` and
//! `information_schema`. Tools and drivers read those to learn what tables
//! there are and what columns they have. Nothing keeps them here: [`Told`]
//! makes the rows that a query reads of the [`Catalog`](oleaph_gql::Catalog)
//! of a space, so they never say anything else than that does.
//!
//! 1. `scalar`, `kind`, `object`, `home`: the types, the numbers and the schemas
//!    that `PostgreSQL` has for what a catalog has;
//! 2. `schema`: what it would keep of the declared tables, each with the rows
//!    that tell of it, and of whom they belong to and who else was granted
//!    something;
//! 3. `rows`: which of them each table of the system has;
//! 4. `tell`: the functions that look things up there.

mod cell;
mod home;
mod kind;
mod object;
mod rows;
mod said;
mod scalar;
mod schema;
mod session;
mod tell;

pub use kind::{modifier, written};
pub use object::Labelled;
pub use said::granted::granted;
pub use scalar::Scalar;
pub use schema::roles::Standing;
pub use session::{ACTIVITY, SETTINGS};
pub use tell::Told;
