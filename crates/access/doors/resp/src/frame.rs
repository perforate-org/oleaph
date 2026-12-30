//! Requests as a Redis client sends them: an array of bulk strings
//! (`*2\r\n$3\r\nGET\r\n$1\r\nk\r\n`), or a line of words, as typed into
//! a terminal (`GET k\r\n`).
//!
//! A [`Reader`] takes the bytes as they arrive, cut anywhere, and gives
//! each request once it is whole. It goes on from where it was, and never
//! reads again what it read, so a request costs what its bytes do however
//! many pieces it comes in.

use std::fmt;

/// The most that one request may hold: what a shard's log takes in one
/// command. A longer one could only be refused once it had all arrived.
pub const MAX_REQUEST: usize = 64 << 20;

/// The most arguments one request may hold, as Redis allows.
pub const MAX_ARGS: usize = 1 << 20;

/// The longest line: a request typed as words, or the header of an
/// array or a bulk string. Redis allows 64 KiB.
pub const MAX_LINE: usize = 64 << 10;

/// What an argument takes beside its bytes, about.
const ARG: usize = size_of::<Vec<u8>>();

/// How many bytes a reader keeps room for between requests, at most.
const KEPT: usize = 64 << 10;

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

/// Its words, with quotes around one that has more than letters, digits and
/// signs, or is empty.
impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, word) in self.args.iter().enumerate() {
            if place > 0 {
                f.write_str(" ")?;
            }
            let word_told = String::from_utf8_lossy(word);
            let is_plain = |byte: &u8| byte.is_ascii_graphic() && *byte != b'"';
            if word.is_empty() || !word.iter().all(is_plain) {
                write!(f, "{word_told:?}")?;
            } else {
                f.write_str(&word_told)?;
            }
        }
        Ok(())
    }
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
    /// A bulk string's length is not a number.
    #[error("invalid bulk length")]
    BulkLength,
    /// A request would hold more than [`MAX_REQUEST`].
    #[error("too big request")]
    LongRequest,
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

/// Reads requests from bytes that arrive in pieces.
#[derive(Debug, Default)]
pub struct Reader {
    /// What arrived, from the last piece that was not all read.
    arrived: Vec<u8>,
    /// How many of those are read.
    taken: usize,
    /// How many after them are known to hold no end of a line.
    searched: usize,
    /// The array whose arguments are arriving, if one is.
    array: Option<Array>,
}

/// An array of bulk strings that did not all arrive yet.
#[derive(Debug)]
struct Array {
    /// How many arguments are to come.
    left: usize,
    args: Vec<Vec<u8>>,
    /// What it may still hold.
    room: usize,
    /// The length of the bulk string whose header came last, if the string
    /// did not.
    bulk: Option<usize>,
}

impl Reader {
    /// Takes `bytes`, which follow those it has.
    pub fn push(&mut self, bytes: &[u8]) {
        drop(self.arrived.drain(..std::mem::take(&mut self.taken)));
        if self.arrived.is_empty() {
            self.arrived.shrink_to(KEPT);
        }
        self.arrived.extend_from_slice(bytes);
    }

    /// How many of the bytes it has are not read.
    #[must_use]
    pub const fn unread(&self) -> usize {
        self.arrived.len().saturating_sub(self.taken)
    }

    /// How many bytes it holds of requests that are not whole: what arrived
    /// of them, and what their arguments cost beside.
    #[must_use]
    pub fn held(&self) -> usize {
        let array = self.array.as_ref().map_or(0, Array::held);
        array.saturating_add(self.unread())
    }

    /// Whether a request began to arrive that is not whole.
    #[must_use]
    pub const fn is_amid(&self) -> bool {
        self.array.is_some() || self.unread() > 0
    }

    /// The next request, unless more must arrive before it is whole. One of
    /// nothing, an empty array or a blank line, is to be skipped.
    ///
    /// # Errors
    ///
    /// When the bytes are not a request: see [`Malformed`]. Nothing can be
    /// read after that.
    pub fn read(&mut self) -> Result<Option<Request>, Malformed> {
        let mut array = match self.array.take() {
            Some(array) => array,
            None => match self.line()? {
                None => return Ok(None),
                Some([b'*', count @ ..]) => Array::of(count)?,
                Some(text) => {
                    let args = words(text).ok_or(Malformed::Unbalanced)?;
                    return Ok(Some(Request::new(args)));
                }
            },
        };
        while let Some(left) = array.left.checked_sub(1) {
            let Some(arg) = self.bulk(&mut array)? else {
                self.array = Some(array);
                return Ok(None);
            };
            array.args.push(arg);
            array.left = left;
        }
        Ok(Some(Request::new(array.args)))
    }

    /// The next argument of `array`, unless more must arrive first.
    fn bulk(&mut self, array: &mut Array) -> Result<Option<Vec<u8>>, Malformed> {
        let length = if let Some(length) = array.bulk {
            length
        } else {
            let Some(header) = self.line()? else {
                return Ok(None);
            };
            let length = array.length(header)?;
            *array.bulk.insert(length)
        };
        let rest = self.arrived.get(self.taken..).unwrap_or_default();
        let Some((body, [first, second, ..])) = rest.split_at_checked(length) else {
            return Ok(None);
        };
        if [*first, *second] != *b"\r\n" {
            return Err(Malformed::Unterminated);
        }
        let body = body.to_vec();
        self.taken = self.taken.saturating_add(length).saturating_add(2);
        array.bulk = None;
        Ok(Some(body))
    }

    /// The next line, without its end, unless that is yet to arrive. A line
    /// ends with `\n`, after an optional `\r`.
    fn line(&mut self) -> Result<Option<&[u8]>, Malformed> {
        let rest = self.arrived.get(self.taken..).unwrap_or_default();
        let within = rest.get(..MAX_LINE).unwrap_or(rest);
        let unseen = within.get(self.searched..).unwrap_or_default();
        let Some(end) = unseen.iter().position(|byte| *byte == b'\n') else {
            if within.len() == MAX_LINE {
                return Err(Malformed::LongLine);
            }
            self.searched = within.len();
            return Ok(None);
        };
        let start = self.taken;
        let end = start.saturating_add(self.searched).saturating_add(end);
        self.taken = end.saturating_add(1);
        self.searched = 0;
        let text = self.arrived.get(start..end).unwrap_or_default();
        Ok(Some(text.strip_suffix(b"\r").unwrap_or(text)))
    }
}

impl Array {
    /// An array of as many arguments as `count` spells.
    fn of(count: &[u8]) -> Result<Self, Malformed> {
        let count = number(count).ok_or(Malformed::ArrayLength)?;
        // Redis takes a length of zero or less as an empty request.
        let left = usize::try_from(count).unwrap_or(0);
        if left > MAX_ARGS {
            return Err(Malformed::ArrayLength);
        }
        Ok(Self {
            left,
            args: Vec::new(),
            room: MAX_REQUEST,
            bulk: None,
        })
    }

    /// What it holds of [`MAX_REQUEST`], without an argument of which only
    /// the header came.
    fn held(&self) -> usize {
        let announced = MAX_REQUEST.saturating_sub(self.room);
        announced.saturating_sub(self.bulk.unwrap_or(0))
    }

    /// The length of the bulk string that `header` starts, for which it has
    /// room.
    fn length(&mut self, header: &[u8]) -> Result<usize, Malformed> {
        let length = header.strip_prefix(b"$").ok_or(Malformed::NotBulk)?;
        let length = number(length).and_then(|length| usize::try_from(length).ok());
        let length = length.ok_or(Malformed::BulkLength)?;
        let room = self.room.checked_sub(ARG);
        let room = room.and_then(|room| room.checked_sub(length));
        self.room = room.ok_or(Malformed::LongRequest)?;
        Ok(length)
    }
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

    use super::{ARG, KEPT, MAX_ARGS, MAX_LINE, Malformed, Reader, Request, number, words};

    #[test]
    fn a_request_is_told_in_words() {
        let request = Request::new(args(&["SET", "k:1", "", "two words", "\"", "é"]));
        assert_eq!(request.to_string(), r#"SET k:1 "" "two words" "\"" "é""#);
    }

    fn args(words: &[&str]) -> Vec<Vec<u8>> {
        words.iter().map(|word| word.as_bytes().to_vec()).collect()
    }

    /// What a reader makes of `bytes`: the first request, and how many bytes
    /// it left.
    fn read(bytes: &[u8]) -> Result<Option<(Request, usize)>, Malformed> {
        let mut reader = Reader::default();
        reader.push(bytes);
        let request = reader.read()?;
        Ok(request.map(|request| (request, reader.unread())))
    }

    #[test]
    fn an_array_of_bulk_strings_is_a_request() {
        let bytes = b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n*1";
        let get = Request::new(args(&["GET", "k"]));
        assert_eq!(read(bytes), Ok(Some((get, 2))), "the first request");
    }

    #[test]
    fn a_line_of_words_is_a_request() {
        let expected = vec![
            b"SET".to_vec(),
            b"k".to_vec(),
            b"a bA\n".to_vec(),
            b"it's".to_vec(),
        ];
        let words = read(b"SET k \"a b\\x41\\n\" 'it\\'s'\r\nPING");
        assert_eq!(words, Ok(Some((Request::new(expected), 4))), "words");
    }

    #[test]
    fn a_line_may_end_without_a_carriage_return() {
        let ping = Request::new(args(&["PING"]));
        assert_eq!(read(b"PING\n"), Ok(Some((ping, 0))));
    }

    #[test]
    fn empty_requests_are_requests_of_nothing() {
        for bytes in [&b"*0\r\n"[..], b"*-1\r\n", b"\r\n", b"  \n"] {
            let nothing = Ok(Some((Request::default(), 0)));
            assert_eq!(read(bytes), nothing, "{bytes:?}");
        }
    }

    #[test]
    fn malformed_requests_are_refused() {
        let cases: [(&[u8], Malformed); 7] = [
            (b"*x\r\n", Malformed::ArrayLength),
            (b"*1048577\r\n", Malformed::ArrayLength),
            (b"*1\r\n:1\r\n", Malformed::NotBulk),
            (b"*1\r\n$-1\r\n", Malformed::BulkLength),
            (b"*1\r\n$x\r\n", Malformed::BulkLength),
            (b"*1\r\n$1\r\nab\r\n", Malformed::Unterminated),
            (b"GET \"k\r\n", Malformed::Unbalanced),
        ];
        for (bytes, malformed) in cases {
            assert_eq!(read(bytes), Err(malformed), "{bytes:?}");
        }
    }

    #[test]
    fn the_most_arguments_are_taken() {
        let most = format!("*{MAX_ARGS}\r\n");
        assert_eq!(read(most.as_bytes()), Ok(None), "waits for them");
    }

    //= docs/redis.md#what-differs-from-redis
    //# A request holds at most 64 MiB in all
    #[test]
    fn a_request_past_the_limit_is_refused_before_it_arrives() {
        let most = 64 * 1024 * 1024 - ARG;
        let one = |length: usize| read(format!("*1\r\n${length}\r\n").as_bytes());
        assert_eq!(one(most), Ok(None), "waits for it");
        assert_eq!(one(most + 1), Err(Malformed::LongRequest), "alone");
        let two = |length: usize| read(format!("*2\r\n$1\r\na\r\n${length}\r\n").as_bytes());
        assert_eq!(two(most - ARG - 1), Ok(None), "waits for the second");
        assert_eq!(two(most - ARG), Err(Malformed::LongRequest), "together");
    }

    #[test]
    fn a_line_past_the_limit_is_refused() {
        let mut reader = Reader::default();
        reader.push(&vec![b'a'; MAX_LINE - 1]);
        assert_eq!(reader.read(), Ok(None), "may still end");
        reader.push(b"a\n");
        assert_eq!(reader.read(), Err(Malformed::LongLine), "too late");
        let mut line = vec![b'a'; MAX_LINE - 1];
        line.push(b'\n');
        let words = Request::new(vec![vec![b'a'; MAX_LINE - 1]]);
        assert_eq!(read(&line), Ok(Some((words, 0))), "the longest");
    }

    #[test]
    fn what_was_read_is_not_read_again() {
        let mut reader = Reader::default();
        reader.push(b"*2\r\n$3\r\nGET\r\n$4\r\nke");
        assert_eq!(reader.read(), Ok(None), "not whole");
        assert_eq!(reader.unread(), 2, "but the end of it is read");
        assert_eq!(reader.held(), 2 * ARG + "GET".len() + "ke".len());
        assert!(reader.is_amid());
        reader.push(b"ys\r\nPI");
        let get = Request::new(args(&["GET", "keys"]));
        assert_eq!(reader.read(), Ok(Some(get)), "whole");
        assert_eq!(reader.read(), Ok(None), "the next is not");
        assert_eq!(reader.searched, 2, "nor searched twice");
        assert!(reader.is_amid(), "of a line too");
        reader.push(b"NG\r\n*1\r\n");
        assert!(reader.read().unwrap().is_some());
        assert_eq!((reader.read(), reader.unread()), (Ok(None), 0));
        assert!(reader.is_amid(), "of an array of which nothing else came");
        reader.push(b"$1\r\na\r\n");
        assert!(reader.read().unwrap().is_some());
        assert!(!reader.is_amid(), "nothing else");
        assert_eq!(reader.held(), 0);
    }

    #[test]
    fn the_room_of_a_long_request_is_given_back() {
        let mut reader = Reader::default();
        reader.push(&Request::new(vec![vec![0; 4 * KEPT]]).encode());
        assert!(reader.read().unwrap().is_some(), "whole");
        reader.push(b"P");
        assert!(reader.arrived.capacity() <= 2 * KEPT, "given back");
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
        fn requests_are_the_same_however_they_are_cut(
            requests in proptest::collection::vec(request(), 0..4),
            long in 1_usize..40,
        ) {
            let bytes: Vec<u8> = requests.iter().flat_map(Request::encode).collect();
            let mut reader = Reader::default();
            let mut whole = Vec::new();
            for piece in bytes.chunks(long) {
                reader.push(piece);
                for _ in 0..=requests.len() {
                    whole.extend(reader.read().unwrap());
                }
            }
            prop_assert_eq!(whole, requests);
            prop_assert_eq!(reader.unread(), 0);
        }

        #[test]
        fn a_request_is_not_whole_before_its_end(request in request()) {
            let encoded = request.encode();
            for cut in 0..encoded.len() {
                prop_assert_eq!(read(&encoded[..cut]), Ok(None), "cut at {}", cut);
            }
            prop_assert_eq!(read(&encoded), Ok(Some((request, 0))));
        }
    }
}
