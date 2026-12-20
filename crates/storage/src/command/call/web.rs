//! The HTTP requests an app's handler takes: a request to a path under
//! the app's mount reaches the app whole, and the handler's response goes
//! back to whoever sent it.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::outcall::{Header, Method, put_headers, read_headers, text};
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
    /// from its `/`, with no headers or body.
    #[must_use]
    pub fn new(method: Method, target: &str) -> Self {
        Self {
            method,
            target: target.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// With the headers `headers`.
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<Header>) -> Self {
        self.headers = headers;
        self
    }

    /// With the body `body`.
    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// What it asks the app to do.
    #[must_use]
    pub const fn method(&self) -> Method {
        self.method
    }

    /// The path and query under the app's mount, from its `/`.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Its headers, in order.
    #[must_use]
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    /// Its body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// `method u8 | target | count u32 | (name | value)* | body`, the
    /// target, each name and value, and the body length prefixed: the
    /// argument a call of the handler carries it as.
    ///
    /// # Errors
    ///
    /// When a part is too long to encode.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = vec![self.method.tag()];
        put_bytes(&mut out, self.target.as_bytes()).map_err(Error::too_large)?;
        put_headers(&mut out, &self.headers)?;
        put_bytes(&mut out, &self.body).map_err(Error::too_large)?;
        Ok(out)
    }

    /// Reads what [`Incoming::to_bytes`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` holds anything else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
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
