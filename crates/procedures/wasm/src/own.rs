//! The procedures of a component that the database itself calls.
//!
//! An app says that it has one by a card of its name, as it says its other
//! procedures: no app that is built already has to export anything more.

use oleaph_rates::Rules;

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

/// The one that works out a result which may be kept for other calls: its
/// arguments are the name of the result and what it is for.
pub(crate) const RESULT: &str = "oleaph:result";

/// Not a procedure: what its card describes is the formats of the app's data.
pub(crate) const FORMATS: &str = "oleaph:migrations";

/// Not a procedure either: what its card describes is how often each may ask
/// the app for something.
pub(crate) const LIMITS: &str = "oleaph:limits";

/// The limits that an app `says` it has.
///
/// # Errors
///
/// When they make no sense: that they do not.
pub(crate) fn limits(says: &str) -> Result<Rules, String> {
    match Rules::read(says) {
        Rules::Unreadable => Err(format!("ERR the limits on requests make no sense: {says}")),
        rules @ Rules::Said(_) => Ok(rules),
    }
}

/// Whether only the database calls the procedure `name`.
pub(crate) fn is_own(name: &str) -> bool {
    name.starts_with(OWN)
}

#[cfg(test)]
mod tests {
    //= docs/apps.md#limit-how-often-each-may-ask
    //# One with a limit that makes no sense is not installed.
    #[test]
    fn limits_that_make_no_sense_are_said_to() {
        let limits = super::limits("1 1000 address /a").unwrap();
        assert_eq!(limits.all().map(<[_]>::len), Some(1));
        let none = super::limits("1 1000 address /a\n0 1000 address /b").unwrap_err();
        assert!(none.contains("0 1000 address /b"), "{none}");
    }
}
