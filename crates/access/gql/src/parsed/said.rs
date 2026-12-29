//! Whether a query may ask what time it is, or who asks.

/// What begins the words that ask for the time.
const TIME: [&str; 5] = [
    "current_",
    "local",
    "now",
    "transaction_timestamp",
    // How long ago something was.
    "age",
];

/// What begins the words that ask about the session.
///
/// The tables and the functions of the system tell of it too, and a column may
/// have who writes by default.
const SESSION: [&str; 10] = [
    "current_",
    "session_user",
    "user",
    "version",
    "pg_",
    "inet_",
    "information_schema",
    "insert",
    "update",
    "merge",
];

/// Whether `query` may ask what time it is.
pub(super) fn asks_the_time(query: &str) -> bool {
    has_any(query, &TIME)
}

/// Whether `query` may ask about the session.
pub(super) fn asks_the_session(query: &str) -> bool {
    has_any(query, &SESSION)
}

/// Whether any of `words` is in `query`, in whichever case.
fn has_any(query: &str, words: &[&str]) -> bool {
    words.iter().any(|word| {
        let mut places = query.as_bytes().windows(word.len());
        places.any(|place| place.eq_ignore_ascii_case(word.as_bytes()))
    })
}
