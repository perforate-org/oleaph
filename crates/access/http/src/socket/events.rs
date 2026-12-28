//! The events of a WebSocket as HTTP carries them, `application/websocket-events`
//! (Pushpin's WebSocket-over-HTTP): each a type, then, for one that holds
//! content, its length in hex and the content.
//!
//! ```text
//! OPEN\r\n
//! TEXT 5\r\n
//! hello\r\n
//! CLOSE 2\r\n
//! \x03\xe8\r\n
//! ```

use oleaph_doors::listening::Message;
use oleaph_storage::Said;

/// The media type of a body of events.
pub(crate) const EVENTS: &str = "application/websocket-events";

/// What happens on a WebSocket, as an app's handler is told and answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// The connection opens: the client asks, and the handler accepts.
    Open,
    /// A message of text, in UTF-8.
    Text(Vec<u8>),
    /// A message of bytes.
    Binary(Vec<u8>),
    /// A ping, with what it carries.
    Ping(Vec<u8>),
    /// A pong, with what it carries.
    Pong(Vec<u8>),
    /// The connection closes, with the code and reason, if any.
    Close(Vec<u8>),
    /// The connection ended without a close.
    Disconnect,
}

impl Message for Event {
    fn size(&self) -> usize {
        self.parts().1.map_or(0, <[u8]>::len)
    }
}

/// Why a body of events does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

const LINE: &[u8] = b"\r\n";

impl From<&Said> for Event {
    fn from(said: &Said) -> Self {
        match said {
            Said::Text(text) => Self::Text(text.as_bytes().to_vec()),
            Said::Bytes(bytes) => Self::Binary(bytes.to_vec()),
        }
    }
}

impl Event {
    /// The message, as nodes hand it to each other when it is published:
    /// a byte that says text (`0`) or bytes (`1`), then the content. Only
    /// messages are published.
    pub(crate) fn published(&self) -> Option<Vec<u8>> {
        let (kind, content) = match self {
            Self::Text(content) => (0, content),
            Self::Binary(content) => (1, content),
            Self::Open | Self::Ping(_) | Self::Pong(_) | Self::Close(_) | Self::Disconnect => {
                return None;
            }
        };
        let mut published = Vec::with_capacity(content.len().saturating_add(1));
        published.push(kind);
        published.extend_from_slice(content);
        Some(published)
    }

    /// The message `published` holds, if it holds one.
    pub(crate) fn of_published(published: &[u8]) -> Option<Self> {
        match published.split_first()? {
            (0, content) => Some(Self::Text(content.to_vec())),
            (1, content) => Some(Self::Binary(content.to_vec())),
            _ => None,
        }
    }

    /// Its type and content, if it holds content.
    fn parts(&self) -> (&'static str, Option<&[u8]>) {
        match self {
            Self::Open => ("OPEN", None),
            Self::Text(content) => ("TEXT", Some(content)),
            Self::Binary(content) => ("BINARY", Some(content)),
            Self::Ping(content) => ("PING", Some(content)),
            Self::Pong(content) => ("PONG", Some(content)),
            // A close without a code says nothing more.
            Self::Close(content) => ("CLOSE", (!content.is_empty()).then_some(content.as_slice())),
            Self::Disconnect => ("DISCONNECT", None),
        }
    }

    /// The event of `kind` with `content`, if `kind` is one.
    fn of(kind: &[u8], content: Vec<u8>) -> Option<Self> {
        Some(match kind {
            b"OPEN" => Self::Open,
            b"TEXT" => Self::Text(content),
            b"BINARY" => Self::Binary(content),
            b"PING" => Self::Ping(content),
            b"PONG" => Self::Pong(content),
            b"CLOSE" => Self::Close(content),
            b"DISCONNECT" => Self::Disconnect,
            _ => return None,
        })
    }
}

/// `events`, as a body carries them.
pub(crate) fn encode(events: &[Event]) -> Vec<u8> {
    let mut body = Vec::new();
    for event in events {
        let (kind, content) = event.parts();
        body.extend_from_slice(kind.as_bytes());
        if let Some(content) = content {
            body.extend_from_slice(format!(" {:x}", content.len()).as_bytes());
            body.extend_from_slice(LINE);
            body.extend_from_slice(content);
        }
        body.extend_from_slice(LINE);
    }
    body
}

/// The events `body` carries.
///
/// # Errors
///
/// [`Malformed`] when a line is not an event, a length is not hex, or the
/// content is shorter than its length or not followed by a line's end.
pub(crate) fn decode(mut body: &[u8]) -> Result<Vec<Event>, Malformed> {
    let mut events = Vec::new();
    while !body.is_empty() {
        let end = body
            .windows(LINE.len())
            .position(|window| window == LINE)
            .ok_or(Malformed)?;
        let (line, rest) = body.split_at(end);
        let rest = rest.get(LINE.len()..).ok_or(Malformed)?;
        let (kind, content, rest) = match line.iter().position(|&byte| byte == b' ') {
            None => (line, Vec::new(), rest),
            Some(space) => {
                let (kind, length) = line.split_at(space);
                let length = std::str::from_utf8(length.get(1..).ok_or(Malformed)?)
                    .ok()
                    .and_then(|hex| usize::from_str_radix(hex, 16).ok())
                    .ok_or(Malformed)?;
                let content = rest.get(..length).ok_or(Malformed)?;
                let after = rest.get(length..).ok_or(Malformed)?;
                let after = after.strip_prefix(LINE).ok_or(Malformed)?;
                (kind, content.to_vec(), after)
            }
        };
        events.push(Event::of(kind, content).ok_or(Malformed)?);
        body = rest;
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::{Event, Malformed, decode, encode};

    #[test]
    fn events_read_back_as_written() {
        let events = vec![
            Event::Open,
            Event::Text(b"hello".to_vec()),
            Event::Binary(vec![0, 13, 10, 255]),
            Event::Ping(Vec::new()),
            Event::Pong(b"p".to_vec()),
            Event::Close(vec![3, 232]),
            Event::Close(Vec::new()),
            Event::Disconnect,
        ];
        let body = encode(&events);
        assert!(body.starts_with(b"OPEN\r\nTEXT 5\r\nhello\r\nBINARY 4\r\n"));
        assert!(body.ends_with(b"CLOSE\r\nDISCONNECT\r\n"));
        assert_eq!(decode(&body).unwrap(), events);
    }

    #[test]
    fn a_body_that_is_not_events_does_not_read() {
        for body in [
            &b"OPEN"[..],
            b"SHOUT\r\n",
            b"TEXT z\r\nhi\r\n",
            b"TEXT 5\r\nhi\r\n",
            b"TEXT 2\r\nhi",
            b"TEXT 2\r\nhi!\r\n",
            b"TEXT \r\n\r\n",
        ] {
            assert_eq!(decode(body), Err(Malformed), "{body:?}");
        }
        assert_eq!(decode(b"").unwrap(), Vec::new());
    }
}
