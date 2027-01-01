//! Queries in Cypher, which begin with that word as they may in Neo4j: `CYPHER MATCH …` or, for
//! the Cypher of a year, `CYPHER 25 MATCH …`.

use leaph_gql::ast::GqlProgram;
use leaph_gql::{GqlError, lexer, parser};

/// The Cypher that `text` has after the word, if it begins with that.
fn after(text: &str) -> Option<&str> {
    let (word, query) = text
        .trim_ascii_start()
        .split_once(|sign: char| sign.is_ascii_whitespace())?;
    if !word.eq_ignore_ascii_case("cypher") {
        return None;
    }
    let query = query.trim_ascii_start();
    let unnumbered = query.trim_start_matches(|sign: char| sign.is_ascii_digit());
    // A number that is not by itself is for the parser to refuse.
    Some(
        if unnumbered.starts_with(|sign: char| sign.is_ascii_whitespace()) {
            unnumbered
        } else {
            query
        },
    )
}

/// The program that `text` says; `None` where it is not in Cypher.
pub(in crate::parsed) fn program(text: &str) -> Option<Result<GqlProgram, GqlError>> {
    let query = after(text)?;
    let before = text.len().saturating_sub(query.len());
    // As long as it was, so that what is wrong is where it says.
    let blank = |(at, sign)| {
        if at < before && sign != '\n' {
            ' '
        } else {
            sign
        }
    };
    let blanked: String = text.char_indices().map(blank).collect();
    Some(parser::parse_cypher(&blanked))
}

/// How many words and signs `text` has, which is in Cypher or else in GQL.
pub(super) fn count(text: &str) -> usize {
    after(text).map_or_else(|| lexer::count(text), lexer::count_cypher)
}

#[cfg(test)]
mod tests {
    use super::{after, count, program};

    #[test]
    fn a_query_in_cypher_says_so_first() {
        for (text, query) in [
            ("CYPHER RETURN 1", Some("RETURN 1")),
            (" cypher\n  25 RETURN 1", Some(" RETURN 1")),
            ("CYPHER 25RETURN 1", Some("25RETURN 1")),
            ("CYPHERS RETURN 1", None),
            ("CYPHER", None),
            ("RETURN 1", None),
        ] {
            assert_eq!(after(text), query, "{text}");
        }
    }

    #[test]
    fn what_is_wrong_is_where_the_whole_text_has_it() {
        let wrong = program("CYPHER 5\nRETURN 1 +").unwrap().unwrap_err();
        let said = wrong.to_string();
        assert!(said.contains("line 2"), "{said}");
        assert!(program("RETURN 1").is_none());
    }

    #[test]
    fn an_edge_is_no_comment() {
        assert_eq!(count("CYPHER MATCH (a)--(b) RETURN a"), 10);
        assert_eq!(count("MATCH (a)--(b) RETURN a"), 5);
    }
}
