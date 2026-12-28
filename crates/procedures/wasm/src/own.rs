//! The procedures of a component that the database itself calls.
//!
//! An app says that it has one by a card of its name, as it says its other
//! procedures: no app that is built already has to export anything more.

/// What the names of those begin with.
const OWN: &str = "oleaph:";

/// The one that sets up the app, given its config.
pub(crate) const SETUP: &str = "oleaph:setup";

/// Whether only the database calls the procedure `name`.
pub(crate) fn is_own(name: &str) -> bool {
    name.starts_with(OWN)
}
