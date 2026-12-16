//! Calls out of the shard: an [`Update`](crate::Update) asks for an HTTP
//! request, and a procedure of the same app takes its answer later, as
//! the arguments of a call of its own.

use crate::__bindings::oleaph::db::outcalls;
use crate::error::Failed;

/// What a request asks the server to do.
pub use outcalls::Method;

/// An HTTP request a procedure asks for, and the procedure of its app
/// that takes the answer.
#[derive(Debug, Clone)]
pub struct Request(outcalls::Request);

impl Request {
    /// `method` to `url`, with no headers or body, whose answer's body may
    /// hold up to `limit` bytes and goes to the procedure `handler`, which
    /// declares no prefixes and is given no context.
    #[must_use]
    pub fn new(method: Method, url: &str, limit: u32, handler: &str) -> Self {
        Self(outcalls::Request {
            method,
            url: url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            limit,
            handler: handler.to_owned(),
            prefixes: Vec::new(),
            context: Vec::new(),
        })
    }

    /// With the header `name: value` too.
    #[must_use]
    pub fn header(mut self, name: &str, value: &[u8]) -> Self {
        self.0.headers.push((name.to_owned(), value.to_vec()));
        self
    }

    /// With the body `body`.
    #[must_use]
    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.0.body = body;
        self
    }

    /// Its handler declaring the key prefixes `prefixes`.
    #[must_use]
    pub fn prefixes(mut self, prefixes: Vec<Vec<u8>>) -> Self {
        self.0.prefixes = prefixes;
        self
    }

    /// Its handler given `context` along with the answer.
    #[must_use]
    pub fn context(mut self, context: Vec<u8>) -> Self {
        self.0.context = context;
        self
    }

    pub(crate) fn into_inner(self) -> outcalls::Request {
        self.0
    }
}

/// What a server answered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Response<'call> {
    /// The status code.
    pub status: u16,
    /// The body.
    pub body: &'call [u8],
    /// Each header's name and value.
    pub headers: Vec<(&'call [u8], &'call [u8])>,
}

/// Why a request brought back no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unanswered {
    /// The server did not answer in time.
    TimedOut,
    /// The namespace does not let its apps call there.
    Forbidden,
    /// The answer's body was larger than the request's limit.
    TooLarge,
    /// The request could not be sent, or its answer read.
    Failed,
}

/// What a request came to, as its handler is given it: the context it
/// carried, and the answer or why there was none.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Answer<'call> {
    /// What the request carried for its handler.
    pub context: &'call [u8],
    /// The answer, or why there was none.
    pub fetched: Result<Response<'call>, Unanswered>,
}

impl<'call> Answer<'call> {
    /// What a request came to, as a handler's call carries it: `args` are
    /// the call's arguments, [`Call::args`](crate::Call::args).
    ///
    /// # Errors
    ///
    /// When the arguments are not an answer.
    pub fn of(args: &'call [Vec<u8>]) -> Result<Self, Failed> {
        let not = || Failed::with("the call carries no answer");
        let (context, rest) = args.split_first().ok_or_else(not)?;
        let (status, rest) = rest.split_first().ok_or_else(not)?;
        let fetched = match status.as_slice() {
            [0, high, low] => {
                let (body, headers) = rest.split_first().ok_or_else(not)?;
                let pairs = headers.chunks_exact(2);
                if !pairs.remainder().is_empty() {
                    return Err(not());
                }
                Ok(Response {
                    status: u16::from_be_bytes([*high, *low]),
                    body,
                    headers: pairs
                        .filter_map(|pair| match pair {
                            [name, value] => Some((name.as_slice(), value.as_slice())),
                            _ => None,
                        })
                        .collect(),
                })
            }
            [1] => Err(Unanswered::TimedOut),
            [2] => Err(Unanswered::Forbidden),
            [3] => Err(Unanswered::TooLarge),
            [4] => Err(Unanswered::Failed),
            _ => return Err(not()),
        };
        Ok(Self { context, fetched })
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Response, Unanswered};

    #[test]
    fn an_answer_reads_as_its_handler_is_called() {
        let args = [
            b"ctx".to_vec(),
            vec![0, 1, 0xF4],
            b"body".to_vec(),
            b"etag".to_vec(),
            b"7".to_vec(),
        ];
        let answer = Answer::of(&args).unwrap();
        assert_eq!(answer.context, b"ctx");
        assert_eq!(
            answer.fetched,
            Ok(Response {
                status: 500,
                body: b"body",
                headers: vec![(&b"etag"[..], &b"7"[..])],
            })
        );
        let unanswered = [
            (1, Unanswered::TimedOut),
            (2, Unanswered::Forbidden),
            (3, Unanswered::TooLarge),
            (4, Unanswered::Failed),
        ];
        for (tag, why) in unanswered {
            let failed = [b"ctx".to_vec(), vec![tag]];
            assert_eq!(Answer::of(&failed).unwrap().fetched, Err(why), "{tag}");
        }
        for broken in [
            vec![],
            vec![b"ctx".to_vec()],
            vec![b"ctx".to_vec(), vec![5]],
            vec![b"ctx".to_vec(), vec![0, 2, 0]],
            vec![
                b"ctx".to_vec(),
                vec![0, 2, 0],
                b"body".to_vec(),
                b"odd".to_vec(),
            ],
        ] {
            assert!(Answer::of(&broken).is_err(), "{broken:?}");
        }
    }
}
