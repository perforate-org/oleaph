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

    /// Appends the reply as `protocol` writes it.
    pub fn encode(&self, protocol: Protocol, out: &mut Vec<u8>) {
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
            Self::Array(items) => {
                line(out, '*', &items.len().to_string());
                for item in items {
                    item.encode(protocol, out);
                }
            }
            Self::Push(items) => {
                match protocol {
                    Protocol::Resp2 => line(out, '*', &items.len().to_string()),
                    Protocol::Resp3 => line(out, '>', &items.len().to_string()),
                }
                for item in items {
                    item.encode(protocol, out);
                }
            }
            Self::Several(replies) => {
                for reply in replies {
                    reply.encode(protocol, out);
                }
            }
            Self::Map(pairs) => {
                match protocol {
                    Protocol::Resp2 => line(out, '*', &pairs.len().saturating_mul(2).to_string()),
                    Protocol::Resp3 => line(out, '%', &pairs.len().to_string()),
                }
                for (key, value) in pairs {
                    key.encode(protocol, out);
                    value.encode(protocol, out);
                }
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
    use super::{Protocol, Reply};
    use crate::refusal::Refusal;

    fn encoded(reply: &Reply, protocol: Protocol) -> String {
        let mut out = Vec::new();
        reply.encode(protocol, &mut out);
        String::from_utf8(out).unwrap()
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
