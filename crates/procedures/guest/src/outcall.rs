//! Calls out of the shard: an [`Update`](crate::Update) asks for an HTTP
//! request, sends a message to a procedure of another app, or sets a
//! timer, and a procedure of the same app takes its answer, reply or
//! firing later, as the arguments of a call of its own.

use crate::__bindings::oleaph::db::outcalls;
use crate::error::Failed;

/// What a request asks the server to do.
pub use outcalls::Method;

/// An HTTP request a procedure asks for, and the procedure of its app that
/// takes the answer.
///
/// It goes to a server ([`Update::call_out`](crate::Update::call_out)) or to
/// the program of a daemon
/// ([`Update::call_daemon`](crate::Update::call_daemon)).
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
    /// The space does not let its apps call there.
    Forbidden,
    /// The answer's body was larger than the request's limit.
    TooLarge,
    /// The request could not be sent, or its answer read.
    Failed,
    /// The app a message called would not take it: it is not installed,
    /// or the keys the message declares are not its to touch. Or the space
    /// has no mailbox for a daemon.
    Refused,
    /// The message was not delivered within the hour, or the daemon's
    /// program did not finish the request within four days.
    Expired,
    /// The app called no longer remembers whether it took the message, as
    /// every answer was lost until long after the hour: it ran once or
    /// never, and never will now.
    Unknown,
    /// Each member of a BFT space's committee sent the request, and
    /// too few of them were answered alike: the server says something
    /// else each time, or answers a repeated request otherwise.
    Disagreed,
    /// The daemon's program failed at the request each time it tried.
    GivenUp,
}

/// Why a message or request brought back nothing, by the tag its
/// handler's call carries.
fn unanswered(status: &[u8]) -> Option<Unanswered> {
    match status {
        [1] => Some(Unanswered::TimedOut),
        [2] => Some(Unanswered::Forbidden),
        [3] => Some(Unanswered::TooLarge),
        [4] => Some(Unanswered::Failed),
        [5] => Some(Unanswered::Refused),
        [6] => Some(Unanswered::Expired),
        [10] => Some(Unanswered::Unknown),
        [11] => Some(Unanswered::Disagreed),
        [12] => Some(Unanswered::GivenUp),
        _ => None,
    }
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
            other => Err(unanswered(other).ok_or_else(not)?),
        };
        Ok(Self { context, fetched })
    }
}

/// A call of a procedure of another app of the same space, which may
/// lie on another shard, and the procedure of its own app that takes the
/// reply.
#[derive(Debug, Clone)]
pub struct Message(outcalls::Message);

impl Message {
    /// A call of `procedure` of `app`, which declares no keys and is given
    /// no arguments, whose reply goes to the procedure `handler`, which
    /// declares no prefixes and is given no context.
    #[must_use]
    pub fn new(app: &str, procedure: &str, handler: &str) -> Self {
        Self(outcalls::Message {
            app: app.to_owned(),
            procedure: procedure.to_owned(),
            keys: Vec::new(),
            args: Vec::new(),
            handler: handler.to_owned(),
            prefixes: Vec::new(),
            context: Vec::new(),
        })
    }

    /// Its procedure declaring the prefixes `keys` of its app's area.
    #[must_use]
    pub fn keys(mut self, keys: Vec<Vec<u8>>) -> Self {
        self.0.keys = keys;
        self
    }

    /// Its procedure given `args`.
    #[must_use]
    pub fn args(mut self, args: Vec<Vec<u8>>) -> Self {
        self.0.args = args;
        self
    }

    /// Its handler declaring the key prefixes `prefixes`.
    #[must_use]
    pub fn prefixes(mut self, prefixes: Vec<Vec<u8>>) -> Self {
        self.0.prefixes = prefixes;
        self
    }

    /// Its handler given `context` along with the reply.
    #[must_use]
    pub fn context(mut self, context: Vec<u8>) -> Self {
        self.0.context = context;
        self
    }

    pub(crate) fn into_inner(self) -> outcalls::Message {
        self.0
    }
}

/// What a procedure a message called replied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Returned<'call> {
    /// It ended well, and replied this.
    Replied(&'call [u8]),
    /// It failed, and said this.
    Failed(&'call [u8]),
}

/// What a message came to, as its handler is given it: the context it
/// carried, and the reply or why there was none.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reply<'call> {
    /// What the message carried for its handler.
    pub context: &'call [u8],
    /// The reply, or why there was none.
    pub replied: Result<Returned<'call>, Unanswered>,
}

impl<'call> Reply<'call> {
    /// What a message came to, as a handler's call carries it: `args`
    /// are the call's arguments, [`Call::args`](crate::Call::args).
    ///
    /// # Errors
    ///
    /// When the arguments are not a reply.
    pub fn of(args: &'call [Vec<u8>]) -> Result<Self, Failed> {
        let not = || Failed::with("the call carries no reply");
        let (context, rest) = args.split_first().ok_or_else(not)?;
        let replied = match rest {
            [tag, reply] if tag.as_slice() == [7] => Ok(Returned::Replied(reply)),
            [tag, reply] if tag.as_slice() == [8] => Ok(Returned::Failed(reply)),
            [tag] => Err(unanswered(tag).ok_or_else(not)?),
            _ => return Err(not()),
        };
        Ok(Self { context, replied })
    }
}

/// A call of a procedure of the same app once the shard's clock reaches
/// a moment.
#[derive(Debug, Clone)]
pub struct Timer(outcalls::Timer);

impl Timer {
    /// A call of the procedure `handler` once the shard's clock reaches
    /// `at`, in milliseconds since the Unix epoch as
    /// [`now`](crate::Query::now) gives it; the handler declares no
    /// prefixes and is given no context.
    #[must_use]
    pub fn new(at: u64, handler: &str) -> Self {
        Self(outcalls::Timer {
            at,
            handler: handler.to_owned(),
            prefixes: Vec::new(),
            context: Vec::new(),
        })
    }

    /// Its handler declaring the key prefixes `prefixes`.
    #[must_use]
    pub fn prefixes(mut self, prefixes: Vec<Vec<u8>>) -> Self {
        self.0.prefixes = prefixes;
        self
    }

    /// Its handler given `context` when it fires.
    #[must_use]
    pub fn context(mut self, context: Vec<u8>) -> Self {
        self.0.context = context;
        self
    }

    pub(crate) fn into_inner(self) -> outcalls::Timer {
        self.0
    }
}

/// A timer that came due, as its handler is given it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fired<'call> {
    /// What the timer carried for its handler.
    pub context: &'call [u8],
}

impl<'call> Fired<'call> {
    /// A timer that came due, as a handler's call carries it: `args` are
    /// the call's arguments, [`Call::args`](crate::Call::args).
    ///
    /// # Errors
    ///
    /// When the arguments are not a timer's.
    pub fn of(args: &'call [Vec<u8>]) -> Result<Self, Failed> {
        match args {
            [context, tag] if tag.as_slice() == [9] => Ok(Self { context }),
            _ => Err(Failed::with("the call carries no timer")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Fired, Reply, Response, Returned, Unanswered};

    #[test]
    fn a_firing_reads_as_its_handler_is_called() {
        let fired = [b"ctx".to_vec(), vec![9]];
        assert_eq!(Fired::of(&fired).unwrap().context, b"ctx");
        for broken in [
            vec![],
            vec![b"ctx".to_vec()],
            vec![b"ctx".to_vec(), vec![7]],
            vec![b"ctx".to_vec(), vec![9], b"x".to_vec()],
        ] {
            assert!(Fired::of(&broken).is_err(), "{broken:?}");
        }
    }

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
            (11, Unanswered::Disagreed),
            (12, Unanswered::GivenUp),
        ];
        for (tag, why) in unanswered {
            let failed = [b"ctx".to_vec(), vec![tag]];
            assert_eq!(Answer::of(&failed).unwrap().fetched, Err(why), "{tag}");
        }
        for broken in [
            vec![],
            vec![b"ctx".to_vec()],
            vec![b"ctx".to_vec(), vec![9]],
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

    #[test]
    fn a_reply_reads_as_its_handler_is_called() {
        let replied = [b"ctx".to_vec(), vec![7], b"ok".to_vec()];
        let reply = Reply::of(&replied).unwrap();
        assert_eq!(reply.context, b"ctx");
        assert_eq!(reply.replied, Ok(Returned::Replied(b"ok")));
        let failed = [b"ctx".to_vec(), vec![8], b"no".to_vec()];
        assert_eq!(
            Reply::of(&failed).unwrap().replied,
            Ok(Returned::Failed(b"no"))
        );
        for (tag, why) in [
            (5, Unanswered::Refused),
            (6, Unanswered::Expired),
            (10, Unanswered::Unknown),
        ] {
            let unanswered = [b"ctx".to_vec(), vec![tag]];
            assert_eq!(Reply::of(&unanswered).unwrap().replied, Err(why), "{tag}");
        }
        for broken in [
            vec![],
            vec![b"ctx".to_vec()],
            vec![b"ctx".to_vec(), vec![9]],
            vec![b"ctx".to_vec(), vec![7]],
            vec![b"ctx".to_vec(), vec![9], b"x".to_vec()],
        ] {
            assert!(Reply::of(&broken).is_err(), "{broken:?}");
        }
    }
}
