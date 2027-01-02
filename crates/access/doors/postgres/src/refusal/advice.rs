//! What is said beside why something was not done: what was wanted, and what to
//! do instead.

use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_sql::{Misroutine, Misrow, SqlError};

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
        SqlError::Routine {
            why: Misroutine::Set,
            ..
        } => "Use RETURN NEXT or RETURN QUERY.",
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
            why: Misroutine::Inline
                | Misroutine::NoBody
                | Misroutine::NoLanguage
                | Misroutine::Language(_)
                | Misroutine::Returned { .. }
                | Misroutine::Row { .. },
            ..
        }
    )
}

/// What a function gives where it says something else for `why`, if that is so.
pub(super) fn given(why: &SqlError) -> Option<String> {
    let SqlError::Routine { why, .. } = why else {
        return None;
    };
    if let Misroutine::Row { why, .. } = why {
        return instead(why);
    }
    if let Misroutine::Given { why, .. } = why {
        return Some(why.to_string());
    }
    let Misroutine::Returned { of, .. } = why else {
        return None;
    };
    Some(of.as_ref().map_or_else(
        || format!("{FINAL} must return exactly one column."),
        |of| format!("Actual return type is {of}."),
    ))
}

/// The query of a function, whose rows are what it gives.
const FINAL: &str = "Final statement";

/// What the rows of a function are where they are not as it says, for `why`.
fn instead(why: &Misrow) -> Option<String> {
    Some(match why {
        Misrow::Many => format!("{FINAL} returns too many columns."),
        Misrow::Few => format!("{FINAL} returns too few columns."),
        Misrow::Column {
            place,
            declared,
            of,
        } => format!("{FINAL} returns {of} instead of {declared} at column {place}."),
        _ => return None,
    })
}

/// What there is to say of a value that there is none of for `why`, each by the
/// letter that a client knows it by.
pub(super) fn more(why: &ExprEvaluationError) -> Vec<(u8, String)> {
    let said = [(b'D', why.detail()), (b'H', why.hint())].into_iter();
    let said = said.filter_map(|(letter, said)| Some((letter, said?.into_owned())));
    said.collect()
}
