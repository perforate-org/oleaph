//! A statement without the values in it.

use std::iter::Peekable;
use std::str::Chars;

use crate::Language;

/// What stands for a value, or for a list of them.
const VALUE: char = '?';
/// The most bytes that are kept of a statement.
const MOST: usize = 4 << 10;

/// `text`, in `language`, with a `?` for each value that is written in it, so
/// that statements that differ in values alone are the same, and none of them
/// tells a value.
///
/// A list of values is one `?`, however long, and so are the rows of an
/// `INSERT`. Comments are left out, as they may tell values too. What is no
/// statement at all is worded the same way: a text whose quotes do not close
/// is a value from there on.
#[must_use]
pub fn shape(language: Language, text: &str) -> String {
    let mut shaped = Shaped::default();
    let mut rest = Rest(text.chars().peekable());
    while let Some(first) = rest.0.next() {
        match first {
            space if space.is_whitespace() => shaped.space(),
            '\'' => {
                rest.quoted('\'', Escapes::of(language, shaped.unprefix()));
                shaped.value();
            }
            '"' if language == Language::Gql => {
                rest.quoted('"', Escapes::Backslash);
                shaped.value();
            }
            '"' | '`' => shaped.name(first, &mut rest),
            // Cypher has them in its patterns, and what comes after may be a value.
            '-' if rest.follows('-') && !(language == Language::Gql && shaped.is_cypher()) => {
                rest.line();
            }
            '/' if rest.follows('*') => rest.block(),
            '/' if language == Language::Gql && rest.follows('/') => rest.line(),
            '$' if language == Language::Sql => {
                rest.dollar();
                shaped.value();
            }
            '$' => shaped.word(first, &mut rest),
            digit if digit.is_ascii_digit() => {
                rest.number();
                shaped.value();
            }
            '.' if rest.0.peek().is_some_and(char::is_ascii_digit) && !shaped.names() => {
                rest.number();
                shaped.value();
            }
            letter if is_word(letter) => shaped.word(letter, &mut rest),
            other => shaped.sign(other),
        }
    }
    shaped.end()
}

/// Whether a word may go on with `letter`.
fn is_word(letter: char) -> bool {
    letter == '_' || letter.is_alphanumeric()
}

/// What of a text in quotes stands for the quote itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escapes {
    /// Two of them.
    Doubled,
    /// Two, or one behind a backslash.
    Backslash,
}

impl Escapes {
    /// Those of a text in `language` that has the word `prefix` right before.
    const fn of(language: Language, prefix: Prefix) -> Self {
        match (language, prefix) {
            (Language::Gql, _) | (_, Prefix::Escaped) => Self::Backslash,
            (Language::Sql | Language::Redis, Prefix::None) => Self::Doubled,
        }
    }
}

/// The word right before a text in quotes that belongs to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
    None,
    /// `E`, after which a backslash escapes.
    Escaped,
}

/// What of the statement was not looked at yet.
struct Rest<'a>(Peekable<Chars<'a>>);

impl Rest<'_> {
    /// Whether `next` comes next.
    fn follows(&mut self, next: char) -> bool {
        self.0.peek() == Some(&next)
    }

    /// Passes over the rest of a text in quotes that `quote` ends.
    fn quoted(&mut self, quote: char, escapes: Escapes) {
        while let Some(letter) = self.0.next() {
            if letter == '\\' && escapes == Escapes::Backslash {
                let _escaped = self.0.next();
            } else if letter == quote && self.0.next_if_eq(&quote).is_none() {
                return;
            }
        }
    }

    /// Passes over the rest of the line.
    fn line(&mut self) {
        let _ended = self.0.by_ref().find(|letter| *letter == '\n');
    }

    /// Passes over the rest of a comment in `/* */`, and those within it.
    fn block(&mut self) {
        let _star = self.0.next();
        let mut depth = 1_usize;
        while depth > 0
            && let Some(letter) = self.0.next()
        {
            if letter == '*' && self.0.next_if_eq(&'/').is_some() {
                depth = depth.saturating_sub(1);
            } else if letter == '/' && self.0.next_if_eq(&'*').is_some() {
                depth = depth.saturating_add(1);
            }
        }
    }

    /// Passes over the rest of a number, with its fraction and exponent.
    fn number(&mut self) {
        let mut before = '0';
        while let Some(letter) = self.0.next_if(|letter| {
            is_word(*letter)
                || *letter == '.'
                || matches!(letter, '-' | '+') && matches!(before, 'e' | 'E')
        }) {
            before = letter;
        }
    }

    /// Passes over the rest of `$1`, or of a text in `$$` or `$tag$`.
    fn dollar(&mut self) {
        let mut tag = String::new();
        while let Some(letter) = self.0.next_if(|letter| is_word(*letter)) {
            tag.push(letter);
        }
        let is_place = tag.starts_with(|first: char| first.is_ascii_digit());
        if is_place || self.0.next_if_eq(&'$').is_none() {
            return;
        }
        let end = format!("${tag}$");
        let mut passed = String::new();
        for letter in self.0.by_ref() {
            passed.push(letter);
            if passed.ends_with(&end) {
                return;
            }
        }
    }
}

/// A statement without values, as far as it was looked at.
#[derive(Debug, Default)]
struct Shaped {
    text: String,
    /// Where the last word began, when nothing came after it.
    word: Option<usize>,
}

impl Shaped {
    fn space(&mut self) {
        self.word = None;
        if !self.text.is_empty() && !self.text.ends_with(' ') {
            self.text.push(' ');
        }
    }

    /// Whether the last thing is a name that a `.` would go on with.
    fn names(&self) -> bool {
        self.text
            .ends_with(|last: char| is_word(last) || matches!(last, '"' | '`' | ')' | ']' | VALUE))
    }

    /// The last word, if nothing came after it.
    fn last_word(&self) -> &str {
        let from = self.word.unwrap_or(self.text.len());
        self.text.get(from..).unwrap_or_default()
    }

    /// Takes off the word that belongs to the text in quotes that follows.
    fn unprefix(&mut self) -> Prefix {
        let word = self.last_word();
        let known = ["e", "b", "x", "n", "u"];
        if !known.iter().any(|known| word.eq_ignore_ascii_case(known)) {
            return Prefix::None;
        }
        let prefix = if word.eq_ignore_ascii_case("e") {
            Prefix::Escaped
        } else {
            Prefix::None
        };
        self.text.truncate(self.word.unwrap_or(self.text.len()));
        prefix
    }

    /// Whether the statement began with the word that says that it is in Cypher.
    fn is_cypher(&self) -> bool {
        let first = self.text.split(' ').next();
        first.is_some_and(|word| word.eq_ignore_ascii_case("cypher"))
    }

    /// A word that begins with `first`.
    fn word(&mut self, first: char, rest: &mut Rest<'_>) {
        let from = self.text.len();
        self.text.push(first);
        while let Some(letter) = rest.0.next_if(|letter| is_word(*letter)) {
            self.text.push(letter);
        }
        self.word = Some(from);
        let word = self.last_word();
        let is_value = ["true", "false"]
            .iter()
            .any(|value| word.eq_ignore_ascii_case(value));
        if is_value {
            self.text.truncate(from);
            self.value();
        }
    }

    /// A name in quotes, which begins with `quote`.
    fn name(&mut self, quote: char, rest: &mut Rest<'_>) {
        self.word = None;
        self.text.push(quote);
        while let Some(letter) = rest.0.next() {
            self.text.push(letter);
            if letter != quote {
                continue;
            }
            if rest.0.next_if_eq(&quote).is_none() {
                return;
            }
            self.text.push(quote);
        }
        // It did not close: it may be anything.
        self.text.clear();
        self.text.push(VALUE);
    }

    /// A value, which goes with those before it in a list.
    fn value(&mut self) {
        self.word = None;
        let signed = self.text.trim_end();
        if let Some(unsigned) = signed.strip_suffix(['-', '+']) {
            let before = unsigned.trim_end();
            if before.is_empty() || before.ends_with(['(', '[', ',', '=', '<', '>', ':']) {
                self.text.truncate(unsigned.len());
            }
        }
        let before = self.text.trim_end();
        match before.strip_suffix(',').map(str::trim_end) {
            Some(list) if list.ends_with(VALUE) => self.text.truncate(list.len()),
            _ => self.text.push(VALUE),
        }
    }

    /// Any other letter.
    fn sign(&mut self, sign: char) {
        const ROW: &str = "(?)";
        self.word = None;
        self.text.push(sign);
        // A row of values goes with the one before it.
        if let Some(rows) = self.text.strip_suffix(ROW)
            && let Some(row) = rows.trim_end().strip_suffix(',')
            && row.trim_end().ends_with(ROW)
        {
            self.text.truncate(row.trim_end().len());
        }
    }

    fn end(mut self) -> String {
        let end = self.text.trim_end_matches([' ', ';']).len();
        self.text.truncate(end);
        if self.text.len() > MOST {
            let cut = (0..=MOST).rev().find(|at| self.text.is_char_boundary(*at));
            self.text.truncate(cut.unwrap_or(0));
            self.text.push('…');
        }
        self.text
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{MOST, shape};
    use crate::Language::{Gql, Sql};

    //= docs/queries.md#see-what-costs-time
    //# Statements that differ in values alone are one, with a `?` for each value.
    #[test]
    fn statements_that_differ_in_values_alone_are_the_same() {
        let same = "SELECT name FROM person WHERE id = ?";
        for text in [
            "SELECT name FROM person WHERE id = 5",
            "SELECT name FROM person WHERE id = -5",
            "SELECT name FROM person WHERE id = $1",
            "SELECT name FROM person WHERE id = 'O''Hara'",
            "SELECT name FROM person WHERE id = E'O\\'Hara'",
            "SELECT name FROM person WHERE id = x'ff'",
            "SELECT name FROM person WHERE id = 1.5e-3",
            "SELECT name FROM person WHERE id = .5",
            "SELECT name FROM person WHERE id = $$O'Hara$$",
            "SELECT name FROM person WHERE id = $a$O$$H$b$ara$a$",
            "SELECT name FROM person WHERE id = true",
            "  SELECT name\n\tFROM person -- of 'ann'\n WHERE id = 5 ; ",
            "SELECT name FROM person /* ann /* bob */ 5 */ WHERE id = 7",
            "SELECT name FROM person WHERE id = 'a\\'",
        ] {
            assert_eq!(shape(Sql, text), same, "{text}");
        }
    }

    #[test]
    fn a_list_of_values_is_one_however_long() {
        let shaped = |text| shape(Sql, text);
        assert_eq!(
            shaped("SELECT a FROM t WHERE b IN (1, 2,-3)"),
            "SELECT a FROM t WHERE b IN (?)"
        );
        assert_eq!(
            shaped("INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y') , (3, 'z')"),
            "INSERT INTO t (a, b) VALUES (?)"
        );
        assert_eq!(shaped("SELECT 1 - 2, a - 3, 4"), "SELECT ? - ?, a - ?");
        assert_eq!(shaped("SELECT 1-2, a, 3"), "SELECT ?-?, a, ?");
        assert_eq!(
            shaped("SELECT f(a), (b), (?)"),
            "SELECT f(a), (b), (?)",
            "names are no values"
        );
    }

    #[test]
    fn what_goes_on_after_a_value_is_kept() {
        assert_eq!(shape(Sql, "SELECT $a, b"), "SELECT ?, b");
        assert_eq!(shape(Sql, "SELECT $1, b"), "SELECT ?, b");
        assert_eq!(shape(Sql, "SELECT x.1, \"x\".1"), "SELECT x.?, \"x\".?");
    }

    #[test]
    fn a_division_is_no_comment() {
        assert_eq!(shape(Sql, "SELECT a / b, c // d"), "SELECT a / b, c // d");
        assert_eq!(shape(Gql, "RETURN a / b // c"), "RETURN a / b");
    }

    #[test]
    fn names_stay_as_they_are() {
        for text in [
            r#"SELECT "Full ""name""", t2.a1, x.b FROM "T 5" AS t2"#,
            "SELECT `a 1` FROM e, b WHERE e = b",
            "SELECT naïve FROM 表",
        ] {
            assert_eq!(shape(Sql, text), text);
        }
    }

    #[test]
    fn gql_quotes_values_in_both_quotes_and_names_its_parameters() {
        assert_eq!(
            shape(
                Gql,
                r#"MATCH (p:Person {name: "a\"b", at: 'c\'d'})-[:KNOWS]->{1,3}(q) // ann
                   WHERE p.age > $least AND q.`full name` <> "x" RETURN q.name LIMIT 5"#
            ),
            "MATCH (p:Person {name: ?, at: ?})-[:KNOWS]->{?}(q) \
             WHERE p.age > $least AND q.`full name` <> ? RETURN q.name LIMIT ?"
        );
    }

    #[test]
    fn two_dashes_in_cypher_are_an_edge() {
        let cypher = "cypher 25 MATCH (a {b: 'x'})-->(c)--({d: 'a\n secret'}) RETURN 5 // ann";
        let shaped = "cypher ? MATCH (a {b: ?})-->(c)--({d: ?}) RETURN ?";
        assert_eq!(shape(Gql, cypher), shaped);
        let others = "MATCH (cypher)-- 'ann'\n RETURN 5";
        assert_eq!(shape(Gql, others), "MATCH (cypher) RETURN ?");
        assert_eq!(shape(Sql, "CYPHER a -- 'ann'"), "CYPHER a");
    }

    #[test]
    fn what_does_not_close_tells_nothing() {
        assert_eq!(shape(Sql, "SELECT 'secret"), "SELECT ?");
        assert_eq!(shape(Sql, "SELECT \"secret"), "?");
        assert_eq!(shape(Sql, "SELECT $$secret$"), "SELECT ?");
        assert_eq!(shape(Sql, "SELECT /* secret"), "SELECT");
        assert_eq!(shape(Gql, "RETURN \"secret\\\""), "RETURN ?");
    }

    #[test]
    fn a_long_one_is_cut() {
        let long = shape(Sql, &format!("SELECT {}", "é".repeat(MOST)));
        assert!(long.len() <= MOST + "…".len(), "{}", long.len());
        assert!(long.ends_with("é…"));
        let most = "a".repeat(MOST);
        assert_eq!(shape(Sql, &most), most, "as long as may be");
    }

    proptest! {
        #[test]
        fn no_value_is_told(
            text in "[a-z'\\\\$ ]{0,12}",
            number in 100_000_u32..,
        ) {
            let quoted = text.replace('\'', "''");
            let asked = format!("SELECT a FROM t WHERE b = 'Q{quoted}Q' AND c = {number}");
            prop_assert_eq!(shape(Sql, &asked), "SELECT a FROM t WHERE b = ? AND c = ?");
        }

        #[test]
        fn a_shape_is_its_own_shape(text in "\\PC{0,60}") {
            for language in [Sql, Gql] {
                let once = shape(language, &text);
                prop_assert_eq!(shape(language, &once), once);
            }
        }
    }
}
