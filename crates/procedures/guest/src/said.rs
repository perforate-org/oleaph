//! What an [`Update`](crate::Update) publishes on its app's channels.

use crate::__bindings::oleaph::db::channels;

/// A message, as a `WebSocket` carries it: text or bytes.
///
/// ```
/// use oleaph_procedure::Said;
///
/// let text = Said::from("hi");
/// assert_ne!(text, Said::from(b"hi".to_vec()), "bytes are no text");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Said {
    /// Text.
    Text(String),
    /// Bytes.
    Bytes(Vec<u8>),
}

impl Said {
    pub(crate) fn into_inner(self) -> channels::Message {
        match self {
            Self::Text(text) => channels::Message::Text(text),
            Self::Bytes(bytes) => channels::Message::Binary(bytes),
        }
    }
}

impl From<String> for Said {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for Said {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<Vec<u8>> for Said {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

impl From<&[u8]> for Said {
    fn from(bytes: &[u8]) -> Self {
        Self::Bytes(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::{Said, channels};

    #[test]
    fn text_and_bytes_are_published_as_such() {
        for text in [Said::from("hi"), Said::from("hi".to_owned())] {
            assert!(matches!(text.into_inner(), channels::Message::Text(text) if text == "hi"));
        }
        for bytes in [Said::from(b"hi".to_vec()), Said::from(b"hi".as_slice())] {
            assert!(
                matches!(bytes.into_inner(), channels::Message::Binary(bytes) if bytes == b"hi")
            );
        }
    }
}
