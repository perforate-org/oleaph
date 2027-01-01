//! What is said beside why something was not done: what was wanted, and what to
//! do instead.

use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_eval::wrong::{Beside, Undefined, Unknown};
use leaph_sql::{Misroutine, SqlError};

/// What may be meant instead by a statement that is refused for `why`.
pub(super) fn advice(why: &SqlError) -> Option<String> {
    if let SqlError::NoTable {
        alias: Some(alias), ..
    } = why
    {
        let hint = format!("Perhaps you meant to reference the table alias \"{alias}\".");
        return Some(hint);
    }
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "these reasons grow, and there is nothing to add to most"
    )]
    let hint = match why {
        SqlError::Misapplied { .. } => {
            "No function matches the given name and argument types. \
             You might need to add explicit type casts."
        }
        SqlError::Overloaded { .. } => {
            "Could not choose a best candidate function. \
             You might need to add explicit type casts."
        }
        SqlError::NoOperator { left: Some(_), .. } => {
            "No operator matches the given name and argument types. \
             You might need to add explicit type casts."
        }
        SqlError::NoOperator { left: None, .. } => {
            "No operator matches the given name and argument type. \
             You might need to add an explicit type cast."
        }
        SqlError::Misassigned { .. } | SqlError::Misdefaulted { .. } => {
            "You will need to rewrite or cast the expression."
        }
        _ => return why.more(),
    };
    Some(hint.to_owned())
}

/// Whether `why` is of a whole statement, and of no part that there would be to point at.
pub(super) const fn is_of_all(why: &SqlError) -> bool {
    matches!(
        why,
        SqlError::Routine {
            why: Misroutine::NoBody
                | Misroutine::NoLanguage
                | Misroutine::Language(_)
                | Misroutine::Returned { .. },
            ..
        }
    )
}

/// What a function gives where it says something else for `why`, if that is so.
pub(super) fn given(why: &SqlError) -> Option<String> {
    let SqlError::Routine {
        why: Misroutine::Returned { of, .. },
        ..
    } = why
    else {
        return None;
    };
    Some(of.as_ref().map_or_else(
        || "Final statement must return exactly one column.".to_owned(),
        |of| format!("Actual return type is {of}."),
    ))
}

/// What there is to say of a value that there is none of for `why`, by the
/// letter that a client knows it by.
pub(super) fn more(why: &ExprEvaluationError) -> Option<(u8, String)> {
    if *why == ExprEvaluationError::Undefined(Undefined::EscapeString) {
        let hint = "Escape string must be empty or one character.";
        return Some((b'H', hint.to_owned()));
    }
    if let ExprEvaluationError::Misspelt(misspelt) = why {
        let beside = misspelt.more()?;
        let letter = if beside == Beside::Order { b'H' } else { b'D' };
        return Some((letter, beside.to_string()));
    }
    let ExprEvaluationError::Unknown(why) = why else {
        return None;
    };
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "there is nothing to add to most"
    )]
    let (letter, said) = match &**why {
        Unknown::Figure(..) => (b'D', "Value must be an integer."),
        Unknown::Word(..) => (
            b'D',
            "The given value did not match any of the allowed values for this field.",
        ),
        Unknown::Great(_) => (
            b'D',
            "Value must be in the range -2147483648 to 2147483647.",
        ),
        Unknown::Hour(_) => (
            b'H',
            "Use the 24-hour clock, or give an hour between 1 and 12.",
        ),
        Unknown::Placeholder(_) => (b'H', "For a single \"%\" use \"%%\"."),
        _ => return None,
    };
    Some((letter, said.to_owned()))
}
