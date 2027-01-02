//! The HTTP requests an app's handler takes: a request to a path under
//! the app's mount reaches the app whole, and the handler's response goes
//! back to whoever sent it.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{Header, Method, put_headers, read_headers, text};
use crate::error::{Error, Result};

/// An HTTP request for an app's handler: its method, the path and query
/// under the app's mount, its headers and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    method: Method,
    target: Box<str>,
    headers: Vec<Header>,
    body: Vec<u8>,
}

impl Incoming {
    /// `method` on `target`, the path and query under the app's mount,
    /// from its `/`, with `headers` and `body`.
    #[must_use]
    pub fn new(method: Method, target: &str, headers: Vec<Header>, body: Vec<u8>) -> Self {
        Self {
            method,
            target: target.into(),
            headers,
            body,
        }
    }

    /// Its method, the path and query under the app's mount, its
    /// headers and its body.
    #[must_use]
    pub fn into_parts(self) -> (Method, Box<str>, Vec<Header>, Vec<u8>) {
        (self.method, self.target, self.headers, self.body)
    }

    /// What it asks the app to do.
    pub(crate) const fn method(&self) -> Method {
        self.method
    }
}

/// `method u8 | target | count u32 | (name | value)* | body`, the target,
/// each name and value, and the body length prefixed: the argument a call
/// of the handler carries it as.
impl TryFrom<&Incoming> for Vec<u8> {
    type Error = Error;

    /// # Errors
    ///
    /// When a part is too long to encode.
    fn try_from(incoming: &Incoming) -> Result<Self> {
        let mut out = vec![incoming.method.tag()];
        put_bytes(&mut out, incoming.target.as_bytes()).map_err(Error::too_large)?;
        put_headers(&mut out, &incoming.headers)?;
        put_bytes(&mut out, &incoming.body).map_err(Error::too_large)?;
        Ok(out)
    }
}

/// The method and the target that the bytes of an [`Incoming`] begin with: what
/// is large comes after.
pub(crate) fn head(bytes: &[u8]) -> Option<(Method, &str)> {
    let mut reader = Reader::new(bytes);
    let method = Method::of(reader.read().ok()?).ok()?;
    let target = std::str::from_utf8(reader.bytes().ok()?).ok()?;
    Some((method, target))
}

/// Reads what the bytes of an [`Incoming`] hold.
impl TryFrom<&[u8]> for Incoming {
    type Error = DecodeError;

    /// # Errors
    ///
    /// When `bytes` holds anything else.
    fn try_from(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let incoming = Self {
            method: Method::of(reader.read()?)?,
            target: text(reader.bytes()?)?,
            headers: read_headers(&mut reader)?,
            body: reader.bytes()?.to_vec(),
        };
        reader.finish()?;
        Ok(incoming)
    }
}
