//! Replies, and how each version of the protocol writes them.
//!
//! RESP3 has types that RESP2 lacks: a null of its own, maps and sets.
//! A reply is built once, and [`Reply::encode`] writes it in the version
//! the connection speaks: a map as a flat array of keys and values in
//! RESP2, a null as a null bulk string.

use std::borrow::Cow;
use std::fmt::Write as _;

use crate::refusal::Refusal;

/// The version of the protocol a connection speaks, which `HELLO`
/// chooses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Protocol {
    /// RESP2, which every connection starts with.
    #[default]
    Resp2,
    /// RESP3.
    Resp3,
}

impl Protocol {
    /// The version `number` names, if one this server speaks.
    #[must_use]
    pub const fn numbered(number: i64) -> Option<Self> {
        match number {
            2 => Some(Self::Resp2),
            3 => Some(Self::Resp3),
            _ => None,
        }
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> i64 {
        match self {
            Self::Resp2 => 2,
            Self::Resp3 => 3,
        }
    }
}

/// A reply to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reply {
    /// A short status, such as `OK` or `PONG`.
    Status(Cow<'static, str>),
    /// The request failed.
    Refused(Refusal),
    /// A number.
    Integer(i64),
    /// A string of bytes.
    Bulk(Vec<u8>),
    /// Nothing: no such key.
    Nil,
    /// Replies in order.
    Array(Vec<Self>),
    /// Nothing in place of an array: an `EXEC` whose watched keys did
    /// not stand.
    NilArray,
    /// Pairs of a key and its value.
    Map(Vec<(Self, Self)>),
    /// What the server sends of its own, out of turn: a message on a
    /// channel listened on, or how listening changed. An array in RESP2.
    Push(Vec<Self>),
    /// Replies one after another, to one request that asks for several,
    /// as `SUBSCRIBE` of several channels does.
    Several(Vec<Self>),
}

impl Reply {
    /// `OK`.
    pub const OK: Self = Self::Status(Cow::Borrowed("OK"));

    /// The value of a key, or nil when there is none.
    #[must_use]
    pub fn value(value: Option<Vec<u8>>) -> Self {
        value.map_or(Self::Nil, Self::Bulk)
    }

    /// A bulk string of `text`.
    #[must_use]
    pub fn text(text: &str) -> Self {
        Self::Bulk(text.as_bytes().to_vec())
    }

    /// The count `count`.
    #[must_use]
    pub fn count(count: usize) -> Self {
        Self::Integer(i64::try_from(count).unwrap_or(i64::MAX))
    }

    /// Reads a reply [`Reply::encode`] wrote in RESP3, as a script's
    /// reply comes from where it ran: a status, error, integer, bulk
    /// string, nil or array; an error as [`Refusal::Scripted`]. `None`
    /// when `bytes` hold anything else, or more.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (reply, rest) = Self::decode_one(bytes)?;
        rest.is_empty().then_some(reply)
    }

    fn decode_one(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&tag, after) = bytes.split_first()?;
        let end = after.windows(2).position(|pair| pair == b"\r\n")?;
        let text = std::str::from_utf8(after.get(..end)?).ok()?;
        let mut rest = after.get(end.checked_add(2)?..)?;
        let reply = match tag {
            b'+' => Self::Status(Cow::Owned(text.to_owned())),
            b'-' => Self::Refused(Refusal::Scripted(text.to_owned())),
            b':' => Self::Integer(text.parse().ok()?),
            b'_' if text.is_empty() => Self::Nil,
            b'$' => {
                let length: usize = text.parse().ok()?;
                let bulk = rest.get(..length)?.to_vec();
                if rest.get(length..length.checked_add(2)?)? != b"\r\n" {
                    return None;
                }
                rest = rest.get(length.checked_add(2)?..)?;
                Self::Bulk(bulk)
            }
            b'*' => {
                let count: usize = text.parse().ok()?;
                let mut items = Vec::with_capacity(count.min(rest.len()));
                for _ in 0..count {
                    let (item, after_item) = Self::decode_one(rest)?;
                    items.push(item);
                    rest = after_item;
                }
                Self::Array(items)
            }
            _ => return None,
        };
        Some((reply, rest))
    }

    /// Appends the reply as `protocol` writes it.
    pub fn encode(&self, protocol: Protocol, out: &mut Vec<u8>) {
        self.open(protocol, out);
        match self {
            Self::Array(items) | Self::Push(items) | Self::Several(items) => {
                for item in items {
                    item.encode(protocol, out);
                }
            }
            Self::Map(pairs) => {
                for (key, value) in pairs {
                    key.encode(protocol, out);
                    value.encode(protocol, out);
                }
            }
            Self::Status(_)
            | Self::Refused(_)
            | Self::Integer(_)
            | Self::Bulk(_)
            | Self::Nil
            | Self::NilArray => {}
        }
    }

    /// Appends all of a reply that holds no others, or what comes before
    /// those that it holds.
    fn open(&self, protocol: Protocol, out: &mut Vec<u8>) {
        match self {
            Self::Status(status) => line(out, '+', status),
            Self::Refused(refusal) => line(out, '-', &refusal.to_string()),
            Self::Integer(number) => line(out, ':', &number.to_string()),
            Self::Bulk(bytes) => {
                line(out, '$', &bytes.len().to_string());
                out.extend_from_slice(bytes);
                out.extend_from_slice(b"\r\n");
            }
            Self::Nil => match protocol {
                Protocol::Resp2 => out.extend_from_slice(b"$-1\r\n"),
                Protocol::Resp3 => out.extend_from_slice(b"_\r\n"),
            },
            Self::NilArray => match protocol {
                Protocol::Resp2 => out.extend_from_slice(b"*-1\r\n"),
                Protocol::Resp3 => out.extend_from_slice(b"_\r\n"),
            },
            Self::Array(items) => line(out, '*', &items.len().to_string()),
            Self::Push(items) => {
                let tag = match protocol {
                    Protocol::Resp2 => '*',
                    Protocol::Resp3 => '>',
                };
                line(out, tag, &items.len().to_string());
            }
            Self::Several(_) => {}
            Self::Map(pairs) => match protocol {
                Protocol::Resp2 => line(out, '*', &pairs.len().saturating_mul(2).to_string()),
                Protocol::Resp3 => line(out, '%', &pairs.len().to_string()),
            },
        }
    }

    /// The replies that it holds, if any.
    fn into_held(self) -> Option<Box<dyn Iterator<Item = Self> + Send>> {
        match self {
            Self::Array(items) | Self::Push(items) | Self::Several(items) => {
                Some(Box::new(items.into_iter()))
            }
            Self::Map(pairs) => Some(Box::new(pairs.into_iter().flat_map(<[Self; 2]>::from))),
            Self::Status(_)
            | Self::Refused(_)
            | Self::Integer(_)
            | Self::Bulk(_)
            | Self::Nil
            | Self::NilArray => None,
        }
    }

    /// About how many bytes it holds.
    pub(crate) fn weight(&self) -> usize {
        let held: usize = match self {
            Self::Bulk(bytes) => bytes.len(),
            Self::Array(items) | Self::Push(items) | Self::Several(items) => items
                .iter()
                .fold(0, |weight, item| weight.saturating_add(item.weight())),
            Self::Map(pairs) => pairs.iter().fold(0, |weight, (key, value)| {
                let pair = key.weight().saturating_add(value.weight());
                weight.saturating_add(pair)
            }),
            Self::Status(_) | Self::Refused(_) | Self::Integer(_) | Self::Nil | Self::NilArray => 0,
        };
        held.saturating_add(size_of::<Self>())
    }
}

/// How much of a reply is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Written {
    /// As much as was asked for, and there may be more.
    Enough,
    /// All of it.
    All,
}

/// A reply that is written a piece at a time, so that a long one is not held
/// twice.
pub(crate) struct Writing {
    protocol: Protocol,
    /// What is left of each reply that holds others, the innermost last.
    left: Vec<Box<dyn Iterator<Item = Reply> + Send>>,
}

impl Writing {
    /// `reply`, none of which is written.
    pub(crate) fn new(reply: Reply, protocol: Protocol) -> Self {
        Self {
            protocol,
            left: vec![Box::new(std::iter::once(reply))],
        }
    }

    /// Appends more of it to `out`, until that holds `enough` or all of the
    /// reply is written.
    pub(crate) fn write(&mut self, enough: usize, out: &mut Vec<u8>) -> Written {
        loop {
            let Some(innermost) = self.left.last_mut() else {
                return Written::All;
            };
            let Some(next) = innermost.next() else {
                let _written = self.left.pop();
                continue;
            };
            next.open(self.protocol, out);
            self.left.extend(next.into_held());
            if out.len() >= enough {
                return Written::Enough;
            }
        }
    }
}

impl From<Refusal> for Reply {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// Appends a line: `tag`, `text`, and its end. A line never holds an end
/// of line of its own, so `text`'s are made spaces.
fn line(out: &mut Vec<u8>, tag: char, text: &str) {
    let mut written = String::with_capacity(text.len().saturating_add(3));
    written.push(tag);
    let _infallible = write!(written, "{}", text.replace(['\r', '\n'], " "));
    written.push_str("\r\n");
    out.extend_from_slice(written.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::{Protocol, Reply, Writing, Written};
    use crate::refusal::Refusal;

    fn encoded(reply: &Reply, protocol: Protocol) -> String {
        let mut out = Vec::new();
        reply.encode(protocol, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn scripted() -> impl proptest::strategy::Strategy<Value = Reply> {
        use proptest::prelude::*;
        let leaf = prop_oneof![
            "[a-z ]{0,8}".prop_map(|text| Reply::Status(text.into())),
            "[A-Z]{1,4} [a-z ]{0,8}".prop_map(|text| Reply::Refused(Refusal::Scripted(text))),
            any::<i64>().prop_map(Reply::Integer),
            proptest::collection::vec(any::<u8>(), 0..12).prop_map(Reply::Bulk),
            Just(Reply::Nil),
        ];
        leaf.prop_recursive(3, 24, 4, |inner| {
            proptest::collection::vec(inner, 0..4).prop_map(Reply::Array)
        })
    }

    proptest::proptest! {
        #[test]
        fn a_reply_is_the_same_in_pieces(reply in scripted(), enough in 1..40_usize) {
            let mut whole = Vec::new();
            reply.encode(Protocol::Resp3, &mut whole);
            let mut writing = Writing::new(reply, Protocol::Resp3);
            let (mut told, mut piece) = (Vec::new(), Vec::new());
            // Each piece but the last holds enough.
            for _ in 0..=whole.len() {
                let written = writing.write(enough, &mut piece);
                let is_enough = piece.len() >= enough;
                proptest::prop_assert_eq!(is_enough, written == Written::Enough);
                told.append(&mut piece);
                if written == Written::All {
                    break;
                }
            }
            proptest::prop_assert_eq!(told, whole);
        }

        #[test]
        fn a_scripts_reply_reads_back(reply in scripted()) {
            let mut out = Vec::new();
            reply.encode(Protocol::Resp3, &mut out);
            proptest::prop_assert_eq!(Reply::decode(&out), Some(reply));
            out.push(b'x');
            proptest::prop_assert_eq!(Reply::decode(&out), None, "bytes left over");
        }
    }

    #[test]
    fn no_more_is_written_than_enough_and_the_rest_of_one() {
        let reply = Reply::Array(vec![Reply::Integer(1), Reply::Integer(2)]);
        let mut writing = Writing::new(reply, Protocol::Resp2);
        let mut out = Vec::new();
        for told in ["*2\r\n", "*2\r\n:1\r\n", "*2\r\n:1\r\n:2\r\n"] {
            assert_eq!(writing.write(told.len(), &mut out), Written::Enough);
            assert_eq!(out, told.as_bytes());
        }
        assert_eq!(writing.write(1, &mut out), Written::All);
    }

    #[test]
    fn what_a_script_never_replies_does_not_read_back() {
        for bytes in [
            &b"%1\r\n"[..],
            b"$3\r\nab\r\n",
            b":x\r\n",
            b"+ok",
            b"_x\r\n",
        ] {
            assert_eq!(Reply::decode(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn each_version_writes_its_own_types() {
        let reply = Reply::Map(vec![
            (Reply::text("a"), Reply::Integer(-1)),
            (Reply::text("b"), Reply::Nil),
        ]);
        assert_eq!(
            encoded(&reply, Protocol::Resp2),
            "*4\r\n$1\r\na\r\n:-1\r\n$1\r\nb\r\n$-1\r\n",
            "RESP2"
        );
        assert_eq!(
            encoded(&reply, Protocol::Resp3),
            "%2\r\n$1\r\na\r\n:-1\r\n$1\r\nb\r\n_\r\n",
            "RESP3"
        );
    }

    #[test]
    fn a_push_is_an_array_in_resp2() {
        let reply = Reply::Several(vec![
            Reply::Push(vec![Reply::text("message"), Reply::text("c")]),
            Reply::Integer(1),
        ]);
        assert_eq!(
            encoded(&reply, Protocol::Resp2),
            "*2\r\n$7\r\nmessage\r\n$1\r\nc\r\n:1\r\n",
            "RESP2"
        );
        assert_eq!(
            encoded(&reply, Protocol::Resp3),
            ">2\r\n$7\r\nmessage\r\n$1\r\nc\r\n:1\r\n",
            "RESP3"
        );
    }

    #[test]
    fn statuses_and_refusals_are_lines() {
        let reply = Reply::Array(vec![Reply::OK, Reply::from(Refusal::Syntax)]);
        assert_eq!(
            encoded(&reply, Protocol::Resp2),
            "*2\r\n+OK\r\n-ERR syntax error\r\n",
            "lines"
        );
    }

    #[test]
    fn a_line_holds_no_end_of_line() {
        let reply = Reply::Status("a\r\nb".into());
        assert_eq!(encoded(&reply, Protocol::Resp2), "+a  b\r\n", "made spaces");
    }

    #[test]
    fn versions_are_numbered() {
        for protocol in [Protocol::Resp2, Protocol::Resp3] {
            assert_eq!(
                Protocol::numbered(protocol.number()),
                Some(protocol),
                "{protocol:?}"
            );
        }
        assert_eq!(Protocol::numbered(1), None, "RESP1");
    }
}
