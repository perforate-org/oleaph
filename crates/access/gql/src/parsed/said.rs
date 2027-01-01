//! Whether a query may ask what time it is, or who asks.

/// What begins the words that ask for the time.
const TIME: [&str; 2] = ["current_", "local"];

/// The functions that ask for it: words that much else goes by too.
const TIMES: [&str; 6] = [
    "now",
    "statement_timestamp",
    "clock_timestamp",
    "transaction_timestamp",
    // How long ago something was.
    "age",
    // When the day began, or the like.
    "truncate",
];

/// The functions that ask for it where they are called of nothing: of something they
/// make what that says.
const NOW: [&str; 5] = ["date", "time", "zoned_time", "datetime", "zoned_datetime"];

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
    let query = query.as_bytes();
    let begins = |word: &str| starts(query, word).next().is_some();
    TIME.iter().any(|word| begins(word))
        || TIMES
            .iter()
            .any(|word| starts(query, word).any(may_be_called))
        || NOW
            .iter()
            .any(|word| starts(query, word).any(may_be_called_of_nothing))
}

/// What is left of `query` after each word that begins with `word`, in whichever
/// case.
fn starts<'q>(query: &'q [u8], word: &str) -> impl Iterator<Item = &'q [u8]> {
    let mut before = None;
    query.iter().enumerate().filter_map(move |(at, byte)| {
        let within = before.replace(*byte).is_some_and(is_of_a_word);
        let left = query.get(at..).filter(|_| !within)?;
        let (begun, left) = left.split_at_checked(word.len())?;
        begun.eq_ignore_ascii_case(word.as_bytes()).then_some(left)
    })
}

/// Whether what is before `left` may be a function that is called there: it is a
/// word of its own, and no name of something else.
fn may_be_called(left: &[u8]) -> bool {
    let left = left.strip_prefix(b"\"").unwrap_or(left).trim_ascii_start();
    // A comment may be between them.
    [&b"("[..], b"/*", b"--"]
        .iter()
        .any(|call| left.starts_with(call))
}

/// Whether what is before `left` may be a function that is called of nothing there.
fn may_be_called_of_nothing(left: &[u8]) -> bool {
    let called = left.trim_ascii_start().strip_prefix(b"(");
    let within = called.map(<[u8]>::trim_ascii_start);
    // A comment may be all that there is.
    within.map_or_else(
        || may_be_called(left),
        |within| {
            [&b")"[..], b"/*", b"--", b"//"]
                .iter()
                .any(|end| within.starts_with(end))
        },
    )
}

/// Whether a word may have `byte` in it.
const fn is_of_a_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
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

#[cfg(test)]
mod tests {
    use super::asks_the_time;

    #[test]
    fn a_function_asks_the_time_and_a_name_like_it_does_not() {
        for query in [
            "SELECT now()",
            "SELECT Now ()",
            "SELECT pg_catalog.now()",
            "SELECT \"now\" ()",
            "SELECT AGE(born) FROM person",
            "SELECT age/* of whom */(born) FROM person",
            "SELECT transaction_timestamp()",
            "SELECT clock_timestamp(), statement_timestamp()",
            "SELECT current_date",
            "RETURN LOCAL_TIME AS here",
            "RETURN DATE()",
            "RETURN zoned_datetime ( ) AS at",
            "RETURN DATE(/* now */)",
            "RETURN time/* now */()",
        ] {
            assert!(asks_the_time(query), "{query}");
        }
        for query in [
            "SELECT age, \"age\" FROM person",
            "SELECT count(message) FROM storage",
            "SELECT known(1)",
            "SELECT * FROM knowledge(1)",
            "SELECT now FROM concurrent_local",
            "SELECT 1 WHERE age IN (1, 2)",
            "RETURN DATE('2026-01-02')",
            "RETURN DATE '2026-01-02'",
            "RETURN n.date",
        ] {
            assert!(!asks_the_time(query), "{query}");
        }
    }
}
