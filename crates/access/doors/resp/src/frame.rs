//! Requests as a Redis client sends them: an array of bulk strings
//! (`*2\r\n$3\r\nGET\r\n$1\r\nk\r\n`), or a line of words, as typed into
//! a terminal (`GET k\r\n`).
//!
//! [`parse`] reads one request from the start of what arrived so far: the
//! request and the bytes it took, or that more must arrive first. It
//! never reads past what it was given, so a request cut anywhere is
//! [`Parsed::Partial`] until the rest arrives.

/// The longest bulk string a request may hold, as Redis's
/// `proto-max-bulk-len` sets by default: 512 MiB.
pub const MAX_BULK: usize = 512 << 20;

/// The most arguments one request may hold, as Redis allows.
pub const MAX_ARGS: usize = 1 << 20;

/// The longest line: a request typed as words, or the header of an
/// array or a bulk string. Redis allows 64 KiB.
pub const MAX_LINE: usize = 64 << 10;

/// One request: the command's name and its arguments, each as bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    args: Vec<Vec<u8>>,
}

impl Request {
    /// A request of `args`, the first the command's name.
    #[must_use]
    pub const fn new(args: Vec<Vec<u8>>) -> Self {
        Self { args }
    }

    /// Its words: the command's name, then its arguments.
    #[must_use]
    pub fn args(&self) -> &[Vec<u8>] {
        &self.args
    }

    /// Its words, taken.
    #[must_use]
    pub fn into_args(self) -> Vec<Vec<u8>> {
        self.args
    }

    /// The request as a client sends it: an array of bulk strings.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = format!("*{}\r\n", self.args.len()).into_bytes();
        for arg in &self.args {
            out.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
            out.extend_from_slice(arg);
            out.extend_from_slice(b"\r\n");
        }
        out
    }
}

/// What the start of the bytes that arrived holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Parsed {
    /// A whole request, which took this many bytes. An empty request,
    /// an empty array or a blank line, is to be skipped.
    Request(Request, usize),
    /// Not a whole request yet: more must arrive.
    Partial,
}

/// Why the bytes are not a request. The connection cannot go on: where
/// the next request starts is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// A line ran past [`MAX_LINE`].
    #[error("too big inline request")]
    LongLine,
    /// An array's length is not a number, or past [`MAX_ARGS`].
    #[error("invalid multibulk length")]
    ArrayLength,
    /// A bulk string's length is not a number, or past [`MAX_BULK`].
    #[error("invalid bulk length")]
    BulkLength,
    /// An array holds something other than bulk strings.
    #[error("expected '$', got something else")]
    NotBulk,
    /// A bulk string does not end where its length says.
    #[error("bulk string is not terminated by CRLF")]
    Unterminated,
    /// A request typed as words opens a quote it does not close.
    #[error("unbalanced quotes in request")]
    Unbalanced,
}

/// Reads one request from the start of `bytes`.
///
/// # Errors
///
/// When the bytes are not a request: see [`Malformed`].
pub fn parse(bytes: &[u8]) -> Result<Parsed, Malformed> {
    match bytes.split_first() {
        None => Ok(Parsed::Partial),
        Some((b'*', rest)) => array(bytes, rest),
        Some(_) => inline(bytes),
    }
}

/// An array of bulk strings, whose header follows the `*` at the start
/// of `all`.
fn array(all: &[u8], header: &[u8]) -> Result<Parsed, Malformed> {
    let Some((count, mut rest)) = line(header)? else {
        return Ok(Parsed::Partial);
    };
    // Redis takes a length of zero or less as an empty request.
    let count = number(count).ok_or(Malformed::ArrayLength)?;
    let count = usize::try_from(count).unwrap_or(0);
    if count > MAX_ARGS {
        return Err(Malformed::ArrayLength);
    }
    // At least four bytes an argument, so a count past what arrived
    // reserves no more than arrived.
    let mut args = Vec::with_capacity(count.min(rest.len().checked_div(4).unwrap_or(0)));
    for _ in 0..count {
        let Some((arg, after)) = bulk(rest)? else {
            return Ok(Parsed::Partial);
        };
        args.push(arg.to_vec());
        rest = after;
    }
    Ok(Parsed::Request(Request::new(args), taken(all, rest)))
}

/// Something read from the start of some bytes, and what follows it.
type Split<'bytes> = (&'bytes [u8], &'bytes [u8]);

/// One bulk string at the start of `bytes`, and what follows it.
fn bulk(bytes: &[u8]) -> Result<Option<Split<'_>>, Malformed> {
    let Some((tag, header)) = bytes.split_first() else {
        return Ok(None);
    };
    if *tag != b'$' {
        return Err(Malformed::NotBulk);
    }
    let Some((length, rest)) = line(header)? else {
        return Ok(None);
    };
    let length = number(length)
        .and_then(|length| usize::try_from(length).ok())
        .filter(|length| *length <= MAX_BULK)
        .ok_or(Malformed::BulkLength)?;
    let Some((body, after)) = rest.split_at_checked(length) else {
        return Ok(None);
    };
    match after.split_at_checked(2) {
        None => Ok(None),
        Some((b"\r\n", after)) => Ok(Some((body, after))),
        Some(_) => Err(Malformed::Unterminated),
    }
}

/// A request typed as one line of words.
fn inline(all: &[u8]) -> Result<Parsed, Malformed> {
    let Some((text, rest)) = line(all)? else {
        return Ok(Parsed::Partial);
    };
    let args = words(text).ok_or(Malformed::Unbalanced)?;
    Ok(Parsed::Request(Request::new(args), taken(all, rest)))
}

/// The line at the start of `bytes`, without its end, and what follows
/// it; `None` when it has not ended yet. A line ends with `\n`, after
/// an optional `\r`.
fn line(bytes: &[u8]) -> Result<Option<Split<'_>>, Malformed> {
    let Some(end) = bytes.iter().take(MAX_LINE).position(|byte| *byte == b'\n') else {
        return if bytes.len() >= MAX_LINE {
            Err(Malformed::LongLine)
        } else {
            Ok(None)
        };
    };
    let (text, rest) = bytes.split_at_checked(end).ok_or(Malformed::LongLine)?;
    let rest = rest.get(1..).unwrap_or_default();
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    Ok(Some((text, rest)))
}

/// How many bytes of `all` come before `rest`, a tail of it.
const fn taken(all: &[u8], rest: &[u8]) -> usize {
    all.len().saturating_sub(rest.len())
}

/// The decimal integer `text` spells: an optional `-`, then digits.
pub(crate) fn number(text: &[u8]) -> Option<i64> {
    let (negative, digits) = match text.split_first() {
        Some((b'-', digits)) => (Sign::Negative, digits),
        _ => (Sign::Positive, text),
    };
    if digits.is_empty() || digits.len() > 19 {
        return None;
    }
    digits.iter().try_fold(0_i64, |sum, digit| {
        let digit = i64::from(digit.checked_sub(b'0').filter(|digit| *digit <= 9)?);
        let sum = sum.checked_mul(10)?;
        match negative {
            Sign::Negative => sum.checked_sub(digit),
            Sign::Positive => sum.checked_add(digit),
        }
    })
}

/// The sign of a number being read.
#[derive(Debug, Clone, Copy)]
enum Sign {
    Negative,
    Positive,
}

/// The words of a line, as Redis splits a request typed into a terminal:
/// apart at spaces, a word in double quotes taking backslash escapes and
/// one in single quotes only `\'`. `None` when a quote is not closed, or
/// a closing quote is not followed by a space.
pub(crate) fn words(text: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut words = Vec::new();
    let mut rest = text;
    // Each word takes at least a byte of the line, so the loop ends by
    // its count, whatever the helpers return.
    for _ in 0..=text.len() {
        rest = trim_start(rest);
        let Some((first, tail)) = rest.split_first() else {
            return Some(words);
        };
        let (word, after) = match first {
            b'"' => double_quoted(tail)?,
            b'\'' => single_quoted(tail)?,
            _ => {
                let end = rest
                    .iter()
                    .position(u8::is_ascii_whitespace)
                    .unwrap_or(rest.len());
                let (word, beyond) = rest.split_at_checked(end)?;
                (word.to_vec(), beyond)
            }
        };
        words.push(word);
        rest = after;
    }
    None
}

/// `bytes` without the spaces at its start.
fn trim_start(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    bytes.get(start..).unwrap_or_default()
}

/// A word in double quotes, from just after the opening one, and what
/// follows its closing one.
fn double_quoted(mut rest: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut word = Vec::new();
    loop {
        let (byte, tail) = rest.split_first()?;
        rest = tail;
        match byte {
            b'"' => return closed(word, rest),
            b'\\' => {
                let (escaped, beyond) = rest.split_first()?;
                rest = beyond;
                let hex = rest.get(..2).and_then(|digits| {
                    let digits = std::str::from_utf8(digits).ok()?;
                    u8::from_str_radix(digits, 16).ok()
                });
                match (escaped, hex) {
                    (b'x', Some(value)) => {
                        word.push(value);
                        rest = rest.get(2..).unwrap_or_default();
                    }
                    (b'n', _) => word.push(b'\n'),
                    (b'r', _) => word.push(b'\r'),
                    (b't', _) => word.push(b'\t'),
                    (b'b', _) => word.push(0x08),
                    (b'a', _) => word.push(0x07),
                    (other, _) => word.push(*other),
                }
            }
            other => word.push(*other),
        }
    }
}

/// A word in single quotes, from just after the opening one, and what
/// follows its closing one.
fn single_quoted(mut rest: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut word = Vec::new();
    loop {
        let (byte, after) = rest.split_first()?;
        rest = after;
        match (byte, rest.first()) {
            (b'\'', _) => return closed(word, rest),
            (b'\\', Some(b'\'')) => {
                word.push(b'\'');
                rest = rest.get(1..).unwrap_or_default();
            }
            (other, _) => word.push(*other),
        }
    }
}

/// `word`, closed by a quote that `rest` follows: only if a space or the
/// end comes next.
fn closed(word: Vec<u8>, rest: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    match rest.first() {
        None => Some((word, rest)),
        Some(next) if next.is_ascii_whitespace() => Some((word, rest)),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{MAX_ARGS, MAX_LINE, Malformed, Parsed, Request, number, parse, words};

    fn args(words: &[&str]) -> Vec<Vec<u8>> {
        words.iter().map(|word| word.as_bytes().to_vec()).collect()
    }

    #[test]
    fn an_array_of_bulk_strings_is_a_request() {
        let bytes = b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n*1";
        let parsed = parse(bytes).unwrap();
        assert_eq!(
            parsed,
            Parsed::Request(Request::new(args(&["GET", "k"])), 20),
            "the first request"
        );
    }

    #[test]
    fn a_line_of_words_is_a_request() {
        let parsed = parse(b"SET k \"a b\\x41\\n\" 'it\\'s'\r\nPING").unwrap();
        let expected = vec![
            b"SET".to_vec(),
            b"k".to_vec(),
            b"a bA\n".to_vec(),
            b"it's".to_vec(),
        ];
        assert_eq!(parsed, Parsed::Request(Request::new(expected), 27), "words");
    }

    #[test]
    fn a_line_may_end_without_a_carriage_return() {
        let parsed = parse(b"PING\n").unwrap();
        assert_eq!(parsed, Parsed::Request(Request::new(args(&["PING"])), 5));
    }

    #[test]
    fn empty_requests_are_requests_of_nothing() {
        for (bytes, taken) in [
            (&b"*0\r\n"[..], 4),
            (b"*-1\r\n", 5),
            (b"\r\n", 2),
            (b"  \n", 3),
        ] {
            assert_eq!(
                parse(bytes).unwrap(),
                Parsed::Request(Request::default(), taken),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn malformed_requests_are_refused() {
        let cases: [(&[u8], Malformed); 7] = [
            (b"*x\r\n", Malformed::ArrayLength),
            (b"*1048577\r\n", Malformed::ArrayLength),
            (b"*1\r\n:1\r\n", Malformed::NotBulk),
            (b"*1\r\n$-1\r\n", Malformed::BulkLength),
            (b"*1\r\n$536870913\r\n", Malformed::BulkLength),
            (b"*1\r\n$1\r\nab\r\n", Malformed::Unterminated),
            (b"GET \"k\r\n", Malformed::Unbalanced),
        ];
        for (bytes, malformed) in cases {
            assert_eq!(parse(bytes), Err(malformed), "{bytes:?}");
        }
    }

    #[test]
    fn the_most_arguments_are_taken() {
        let most = format!("*{MAX_ARGS}\r\n");
        assert_eq!(
            parse(most.as_bytes()),
            Ok(Parsed::Partial),
            "waits for them"
        );
    }

    #[test]
    fn a_line_past_the_limit_is_refused() {
        let long = vec![b'a'; MAX_LINE];
        assert_eq!(parse(&long), Err(Malformed::LongLine), "no end in sight");
        let shorter = vec![b'a'; MAX_LINE - 1];
        assert_eq!(parse(&shorter), Ok(Parsed::Partial), "may still end");
    }

    #[test]
    fn a_closing_quote_must_end_a_word() {
        assert_eq!(words(b"\"a\"b"), None, "double");
        assert_eq!(words(b"'a'b"), None, "single");
        assert_eq!(words(b"'a' b"), Some(args(&["a", "b"])), "spaced");
    }

    #[test]
    fn numbers_are_strict() {
        assert_eq!(number(b"-12"), Some(-12), "negative");
        assert_eq!(number(b"9223372036854775807"), Some(i64::MAX), "max");
        assert_eq!(number(b"-9223372036854775808"), Some(i64::MIN), "min");
        for text in [&b""[..], b"-", b"+1", b"1 ", b"9223372036854775808", b"0x1"] {
            assert_eq!(number(text), None, "{text:?}");
        }
    }

    fn request() -> impl Strategy<Value = Request> {
        proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..12), 0..6)
            .prop_map(Request::new)
    }

    proptest! {
        #[test]
        fn requests_round_trip_and_each_prefix_is_partial(request in request(), tail in proptest::collection::vec(any::<u8>(), 0..4)) {
            let encoded = request.encode();
            let mut bytes = encoded.clone();
            bytes.extend_from_slice(&tail);
            prop_assert_eq!(parse(&bytes), Ok(Parsed::Request(request, encoded.len())));
            for cut in 0..encoded.len() {
                prop_assert_eq!(parse(&encoded[..cut]), Ok(Parsed::Partial), "cut at {}", cut);
            }
        }

        #[test]
        fn parsing_never_takes_more_than_it_was_given(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(Parsed::Request(_, taken)) = parse(&bytes) {
                prop_assert!(taken > 0 && taken <= bytes.len(), "took {}", taken);
            }
        }
    }
}
