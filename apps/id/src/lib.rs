//! Oleaph ID: one account with which a person signs in to many apps.
//!
//! An account has ways in ([`Kind`]): passkeys, browsers that it remembers, and
//! a recovery code. Each is a key of the person's, by its principal. The account
//! keeps, for each space it signed in to, the numbers that the space's apps know
//! its owner by, and the domains at which the owner let each number be used.
//!
//! Signing in gives the app's word ([`Word`](oleaph_procedure::Word)) that the
//! key of a page speaks for one of these numbers. Nothing in what a space is
//! given tells which account it is of.
//!
//! [`answer`] is all of the app but its pages: `apps/id/app` puts it behind
//! HTTP.
//!
//! # Who may do what
//!
//! | | passkey | browser | recovery code |
//! | --- | --- | --- | --- |
//! | sign in to an app, sign out anywhere | yes | yes | sign out only |
//! | let another browser in | yes | yes | no |
//! | add and remove the other ways, close the account | yes | no | yes |
//!
//! So whoever gets at an unlocked browser can use the account, but not take it
//! over.

mod account;
mod api;
mod hex;
mod invitation;
mod kept;
mod key;
mod number;
mod person;
mod refused;
mod signin;
mod way;

pub use api::{Answer, Asked, answer};
pub use way::Kind;

#[cfg(test)]
mod tests;
