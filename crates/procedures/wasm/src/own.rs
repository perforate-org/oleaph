//! The procedures of a component that the database itself calls.
//!
//! An app says that it has one by a card of its name, as it says its other
//! procedures: no app that is built already has to export anything more.

/// What the names of those begin with.
const OWN: &str = "oleaph:";

/// The one that sets up the app, given its config.
pub(crate) const SETUP: &str = "oleaph:setup";

/// The one that writes some values in the format that the app writes now: its
/// arguments are their keys and the values, by turns.
pub(crate) const REWRITE: &str = "oleaph:migrate";

/// The one that does what a change of the format does once: its argument is
/// the number of the change.
pub(crate) const ONCE: &str = "oleaph:once";

/// Not a procedure: what its card describes is the formats of the app's data.
pub(crate) const FORMATS: &str = "oleaph:migrations";

/// Whether only the database calls the procedure `name`.
pub(crate) fn is_own(name: &str) -> bool {
    name.starts_with(OWN)
}
