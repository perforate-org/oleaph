//! Conditions as people write them: what may stand after `WHERE` in SQL,
//! less what a search cannot keep to.
//!
//! ```text
//! condition = condition OR condition | condition AND condition | NOT condition
//!           | ( condition ) | test
//! test      = field (= | <> | != | < | <= | > | >=) value
//!           | field [NOT] IN ( value, … )
//!           | field [NOT] BETWEEN value AND value
//!           | field [NOT] LIKE 'beginning%'
//!           | field IS [NOT] NULL
//! value     = 'text' | number | TRUE | FALSE | NULL
//! field     = name | "any name" | field.field
//! ```

use std::iter::Peekable;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use serde_json::Number;

use super::Filter;
use crate::facts::value_of;

/// The longest text [`read_filter`] reads, in bytes.
pub const MAX_FILTER_BYTES: usize = 65_536;

/// How deep conditions may stand in each other.
const DEEPEST: u8 = 64;

/// Why a text is no [`Filter`], and where in it that shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("at character {at}: {why}")]
#[non_exhaustive]
pub struct BadFilter {
    /// Which character of the text, from 1.
    at: usize,
    why: Misread,
}

impl BadFilter {
    /// Which character of the text it shows at, from 1.
    #[must_use]
    pub const fn at(&self) -> usize {
        self.at
    }

    /// Why it is none.
    #[must_use]
    pub const fn why(&self) -> &Misread {
        &self.why
    }
}

/// Why a text is no [`Filter`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Misread {
    /// Something else should stand here.
    #[error("{0} is expected here")]
    Expected(&'static str),
    /// A quote opens and does not close.
    #[error("this quote does not close")]
    Unclosed,
    /// A pattern that is not a beginning and a `%`.
    #[error("only a pattern such as 'beginning%' is searched for")]
    Pattern,
    /// A value that something is to be less or greater than has no order.
    #[error("this value has no order")]
    Unordered,
    /// Conditions stand too deep in each other.
    #[error("conditions stand more than {DEEPEST} deep in each other")]
    Deep,
    /// The text is too long.
    #[error("it is longer than {MAX_FILTER_BYTES} bytes")]
    Long,
}

/// Reads a condition written as after `WHERE` in SQL:
///
/// ```
/// use oleaph_index::read_filter;
///
/// let filter = read_filter("price < 20000 AND brand IN ('foo', 'bar')")?;
/// let inside = read_filter(r#"size.width BETWEEN 1 AND 2.5 OR NOT "在庫" IS NULL"#)?;
/// assert!(read_filter("price <").is_err());
/// # Ok::<(), oleaph_index::BadFilter>(())
/// ```
///
/// It takes comparisons of a field with a value, `IN`, `BETWEEN`, `LIKE`
/// with a beginning alone, `IS NULL`, `AND`, `OR`, `NOT` and parentheses.
/// The names of fields count upper and lower case.
///
/// # Errors
///
/// `text` is not such a condition: where that shows, and why.
pub fn read_filter(text: &str) -> Result<Filter, BadFilter> {
    if text.len() > MAX_FILTER_BYTES {
        let why = Misread::Long;
        return Err(BadFilter { at: 1, why });
    }
    let mut reading = Reading {
        tokens: Tokens::of(text)?.into_iter().peekable(),
        end: text.chars().count().saturating_add(1),
    };
    let filter = reading.either(0)?;
    match reading.tokens.next() {
        None => Ok(filter),
        Some((at, _)) => Err(expected(at, "AND, OR or the end")),
    }
}

const fn expected(at: usize, what: &'static str) -> BadFilter {
    BadFilter {
        at,
        why: Misread::Expected(what),
    }
}

/// A piece of the text.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A name or a keyword, as written.
    Word(String),
    /// A name in double quotes.
    Quoted(String),
    Text(String),
    Number(Number),
    Compare(CmpOp),
    Open,
    Close,
    Comma,
    Dot,
}

impl Token {
    /// Whether it is `keyword`, in upper or lower case.
    fn is(&self, keyword: &str) -> bool {
        matches!(self, Self::Word(word) if word.eq_ignore_ascii_case(keyword))
    }
}

/// The tokens of a text, each with which character it starts at, from 1.
struct Tokens<'a> {
    /// What is still to be read.
    rest: &'a str,
    /// The character to come, from 1.
    at: usize,
}

impl<'a> Tokens<'a> {
    fn of(text: &'a str) -> Result<Vec<(usize, Token)>, BadFilter> {
        let mut tokens = Self { rest: text, at: 1 };
        let mut all = Vec::new();
        // Each token has a character at least.
        for _ in text.chars() {
            let _spaces = tokens.run(char::is_whitespace);
            let at = tokens.at;
            match tokens.token() {
                Ok(Some(token)) => all.push((at, token)),
                Ok(None) => break,
                Err(why) => return Err(BadFilter { at, why }),
            }
        }
        Ok(all)
    }

    /// The first `length` bytes from here on, which are passed over.
    fn take(&mut self, length: usize) -> &'a str {
        let (taken, rest) = self
            .rest
            .split_at_checked(length)
            .unwrap_or((self.rest, ""));
        self.rest = rest;
        self.at = self.at.saturating_add(taken.chars().count());
        taken
    }

    /// The character to come, passed over, if it is `one`.
    fn next_is(&mut self, one: char) -> bool {
        let is_one = self.rest.starts_with(one);
        if is_one {
            let _one = self.take(one.len_utf8());
        }
        is_one
    }

    /// The text of the characters from here on that are as `is` says.
    fn run(&mut self, is: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !is(c));
        self.take(end.unwrap_or(self.rest.len()))
    }

    /// The next token; `None` at the end.
    fn token(&mut self) -> Result<Option<Token>, Misread> {
        let Some(first) = self.rest.chars().next() else {
            return Ok(None);
        };
        if first.is_alphabetic() || first == '_' {
            let word = self.run(|c| c.is_alphanumeric() || c == '_');
            return Ok(Some(Token::Word(word.to_owned())));
        }
        if first.is_ascii_digit() || first == '-' {
            return self.number().map(Some);
        }
        let _first = self.take(first.len_utf8());
        Ok(Some(match first {
            '\'' => Token::Text(self.quoted(first)?),
            '"' => Token::Quoted(self.quoted(first)?),
            '(' => Token::Open,
            ')' => Token::Close,
            ',' => Token::Comma,
            '.' => Token::Dot,
            '=' => Token::Compare(CmpOp::Eq),
            '!' if self.next_is('=') => Token::Compare(CmpOp::Ne),
            '>' if self.next_is('=') => Token::Compare(CmpOp::Ge),
            '>' => Token::Compare(CmpOp::Gt),
            '<' if self.next_is('=') => Token::Compare(CmpOp::Le),
            '<' if self.next_is('>') => Token::Compare(CmpOp::Ne),
            '<' => Token::Compare(CmpOp::Lt),
            _ => return Err(Misread::Expected("a field, a value or an operator")),
        }))
    }

    /// The number from here on, as JSON writes them.
    fn number(&mut self) -> Result<Token, Misread> {
        let digits = self.run(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
        let number = digits.parse().map_err(|_| Misread::Expected("a number"))?;
        Ok(Token::Number(number))
    }

    /// What stands before the closing `quote`; two in a row are one that is
    /// in the text.
    fn quoted(&mut self, quote: char) -> Result<String, Misread> {
        // Where the last quote is that has no other after it yet.
        let mut last: Option<usize> = None;
        for (place, _) in self.rest.match_indices(quote) {
            last = match last {
                Some(one) if one.checked_add(quote.len_utf8()) == Some(place) => None,
                Some(_) => break,
                None => Some(place),
            };
        }
        let text = self.take(last.ok_or(Misread::Unclosed)?);
        let _closing = self.next_is(quote);
        Ok(text.replace(
            &[quote, quote].iter().collect::<String>(),
            &quote.to_string(),
        ))
    }
}

/// The tokens left to read.
struct Reading {
    tokens: Peekable<std::vec::IntoIter<(usize, Token)>>,
    /// Which character would follow the last, from 1.
    end: usize,
}

impl Reading {
    /// Which character the next token starts at.
    fn at(&mut self) -> usize {
        self.tokens.peek().map_or(self.end, |&(at, _)| at)
    }

    /// Whether `token` is next, which is then taken.
    fn takes(&mut self, token: &Token) -> bool {
        self.tokens.next_if(|(_, next)| next == token).is_some()
    }

    /// Whether `keyword` is next, which is then taken.
    fn takes_word(&mut self, keyword: &str) -> bool {
        self.tokens.next_if(|(_, next)| next.is(keyword)).is_some()
    }

    fn need(&mut self, token: &Token, what: &'static str) -> Result<(), BadFilter> {
        let at = self.at();
        let is_next = self.takes(token);
        is_next.then_some(()).ok_or_else(|| expected(at, what))
    }

    fn need_word(&mut self, keyword: &'static str) -> Result<(), BadFilter> {
        let at = self.at();
        let is_next = self.takes_word(keyword);
        is_next.then_some(()).ok_or_else(|| expected(at, keyword))
    }

    /// Conditions with `OR` between, `depth` deep in others.
    fn either(&mut self, depth: u8) -> Result<Filter, BadFilter> {
        let mut filters = vec![self.both(depth)?];
        while self.takes_word("OR") {
            filters.push(self.both(depth)?);
        }
        Ok(joined(filters, Filter::or))
    }

    /// Conditions with `AND` between.
    fn both(&mut self, depth: u8) -> Result<Filter, BadFilter> {
        let mut filters = vec![self.condition(depth)?];
        while self.takes_word("AND") {
            filters.push(self.condition(depth)?);
        }
        Ok(joined(filters, Filter::and))
    }

    fn condition(&mut self, depth: u8) -> Result<Filter, BadFilter> {
        let at = self.at();
        let inner = || {
            let inner = depth.checked_add(1).filter(|&depth| depth < DEEPEST);
            let why = Misread::Deep;
            inner.ok_or(BadFilter { at, why })
        };
        if self.takes_word("NOT") {
            return Ok(!self.condition(inner()?)?);
        }
        if self.takes(&Token::Open) {
            let filter = self.either(inner()?)?;
            self.need(&Token::Close, "a closing parenthesis")?;
            return Ok(filter);
        }
        self.test()
    }

    /// A test of one field.
    fn test(&mut self) -> Result<Filter, BadFilter> {
        let field = self.field()?;
        let at = self.at();
        if let Some((_, Token::Compare(op))) = self
            .tokens
            .next_if(|(_, next)| matches!(next, Token::Compare(_)))
        {
            return self.compared(&field, op);
        }
        if self.takes_word("IS") {
            let is_there = self.takes_word("NOT");
            self.need_word("NULL")?;
            let there = Filter::exists(&field);
            return Ok(if is_there { there } else { !there });
        }
        let is_not = self.takes_word("NOT");
        let is = if self.takes_word("IN") {
            self.among(&field)?
        } else if self.takes_word("BETWEEN") {
            let from = self.compared(&field, CmpOp::Ge)?;
            self.need_word("AND")?;
            from.and(self.compared(&field, CmpOp::Le)?)
        } else if self.takes_word("LIKE") {
            self.like(&field)?
        } else {
            return Err(expected(at, "a comparison, IN, BETWEEN, LIKE or IS"));
        };
        Ok(if is_not { !is } else { is })
    }

    /// The name of a field, whose parts have dots between.
    fn field(&mut self) -> Result<String, BadFilter> {
        let mut field = String::new();
        loop {
            let at = self.at();
            match self.tokens.next() {
                Some((_, Token::Word(name) | Token::Quoted(name))) => field.push_str(&name),
                _ => return Err(expected(at, "a field")),
            }
            if !self.takes(&Token::Dot) {
                return Ok(field);
            }
            field.push('.');
        }
    }

    fn value(&mut self) -> Result<Value, BadFilter> {
        let at = self.at();
        let value = match self.tokens.next() {
            Some((_, Token::Text(text))) => Some(Value::Text(text)),
            Some((_, Token::Number(number))) => value_of(&number.into()),
            Some((_, word)) if word.is("TRUE") => Some(Value::Bool(true)),
            Some((_, word)) if word.is("FALSE") => Some(Value::Bool(false)),
            Some((_, word)) if word.is("NULL") => Some(Value::Null),
            _ => None,
        };
        value.ok_or_else(|| expected(at, "a value"))
    }

    /// That `field` compares with the next value as `op` says.
    fn compared(&mut self, field: &str, op: CmpOp) -> Result<Filter, BadFilter> {
        let at = self.at();
        let value = self.value()?;
        let why = Misread::Unordered;
        Filter::compare(field, op, &value).map_err(|_| BadFilter { at, why })
    }

    /// That `field` is one of the values in parentheses.
    fn among(&mut self, field: &str) -> Result<Filter, BadFilter> {
        self.need(&Token::Open, "an opening parenthesis")?;
        let mut filters = vec![self.compared(field, CmpOp::Eq)?];
        while self.takes(&Token::Comma) {
            filters.push(self.compared(field, CmpOp::Eq)?);
        }
        self.need(&Token::Close, "a comma or a closing parenthesis")?;
        Ok(joined(filters, Filter::or))
    }

    /// That `field` is a text as the pattern to come has it.
    fn like(&mut self, field: &str) -> Result<Filter, BadFilter> {
        let at = self.at();
        let Some((_, Token::Text(pattern))) = self.tokens.next() else {
            return Err(expected(at, "a pattern in quotes"));
        };
        let why = Misread::Pattern;
        let beginning = beginning(&pattern).ok_or(BadFilter { at, why })?;
        Ok(Filter::starts_with(field, &beginning))
    }
}

/// What a text that `pattern` matches begins with, if that is all it asks: a
/// `\` before a character takes it as it is.
fn beginning(pattern: &str) -> Option<String> {
    let mut chars = pattern.strip_suffix('%')?.chars();
    let mut beginning = String::new();
    while let Some(c) = chars.next() {
        match c {
            '%' | '_' => return None,
            // The `%` at the end is itself, not whatever follows.
            '\\' => beginning.push(chars.next()?),
            _ => beginning.push(c),
        }
    }
    Some(beginning)
}

/// `filters`, of which there is one at least, with `join` between: in halves,
/// so that however many there are, few stand in each other.
fn joined(mut filters: Vec<Filter>, join: fn(Filter, Filter) -> Filter) -> Filter {
    let halvings = filters.len().next_power_of_two().trailing_zeros();
    for _ in 0..halvings {
        let mut pairs = std::mem::take(&mut filters).into_iter();
        while let Some(one) = pairs.next() {
            filters.push(match pairs.next() {
                Some(other) => join(one, other),
                None => one,
            });
        }
    }
    filters.pop().unwrap_or_else(Filter::unknown)
}
