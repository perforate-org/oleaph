//! What a request asks of a space.

use std::pin::Pin;
use std::str::FromStr;

use hyper::HeaderMap;
use oleaph_codec::Reader;
use oleaph_driver::{Answer, Failure, Graph, Live, Rows, Space, Stop, Stopper};
use oleaph_storage::Deadline;

/// The header that says for which user the graph is asked: a principal, or
/// [`NOBODY`].
pub(crate) const USER: &str = "oleaph-user";

/// Someone who did not sign in, as [`USER`] says it.
const NOBODY: &str = "nobody";

/// What the last part of a path asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// The value of the key that the body is.
    Get,
    /// The values of the keys of the body.
    Values,
    /// The entries of the window that the body is.
    Range,
    /// The first of them, and how to ask for the next.
    Page,
    /// The writes of the body.
    Write,
    /// The value of the key that the body is, with a token to write by while
    /// it stays.
    Look,
    /// The writes of the body, after such a token, if it stayed.
    Rewrite,
    /// The statement that the body is.
    Query,
    /// The statement, after a moment, as of that, or as of now if it is `0`.
    /// The answer begins with the moment.
    Then,
}

/// What the last part of a path asks for whose answer goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flowing {
    /// The rows of the statement that the body is.
    Rows,
    /// The questions of the body, again whenever an answer changes.
    Live,
}

/// Any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// Is answered at once.
    Once(Act),
    /// Is answered bit by bit.
    Flowing(Flowing),
    /// A transaction, over a `WebSocket`.
    Transact,
}

/// There is nothing of the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node knows no such request: is the client of a later release?")]
pub(crate) struct Unheard;

impl FromStr for Asked {
    type Err = Unheard;

    fn from_str(name: &str) -> Result<Self, Unheard> {
        Ok(Self::Once(match name {
            "get" => Act::Get,
            "values" => Act::Values,
            "range" => Act::Range,
            "page" => Act::Page,
            "write" => Act::Write,
            "look" => Act::Look,
            "rewrite" => Act::Rewrite,
            "query" => Act::Query,
            "then" => Act::Then,
            "rows" => return Ok(Self::Flowing(Flowing::Rows)),
            "live" => return Ok(Self::Flowing(Flowing::Live)),
            "transact" => return Ok(Self::Transact),
            _ => return Err(Unheard),
        }))
    }
}

/// The graph of `space`, for the user whom `headers` name if they do.
pub(crate) fn graph(space: Space, headers: &HeaderMap) -> Result<Graph, Failure> {
    let user = headers.get(USER).map(|user| user.to_str()).transpose();
    asker(space, user.map_err(|error| Failure::invalid(&error))?)
}

/// The graph of `space`, for `user` if it is one's, as [`USER`] says it.
fn asker(space: Space, user: Option<&str>) -> Result<Graph, Failure> {
    let graph = Graph::new(space);
    match user {
        None => Ok(graph),
        Some(user) => graph.for_user((user != NOBODY).then_some(user)),
    }
}

/// Stops what reads once nobody waits for it: this is dropped then.
struct Waiting(Option<Stopper>);

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(stopper) = self.0.take() {
            stopper.stop();
        }
    }
}

impl Act {
    /// What `graph` and its space answer the act with `body`.
    ///
    /// What writes goes on when whoever asked is gone: stopped half way it could
    /// leave keys locked for a while.
    pub(crate) async fn answer(self, graph: Graph, body: Vec<u8>) -> Answer {
        let (stopper, stop) = Stop::new();
        let _waiting = Waiting(Some(stopper));
        let task = tokio::spawn(self.run(graph, body, stop));
        task.await
            .unwrap_or_else(|error| Err(Failure::internal(&error)))
    }

    async fn run(self, graph: Graph, body: Vec<u8>, stop: Stop) -> Answer {
        let space = graph.space();
        match self {
            Self::Get => space.get(&body).await,
            Self::Values => space.get_many(&body).await,
            Self::Range => space.range(&body, stop).await,
            Self::Page => space.page(&body).await,
            Self::Write => space.write(&body).await,
            Self::Look => {
                let look = space.look(&body).await?;
                let mut answer = Vec::new();
                oleaph_codec::put_bytes(&mut answer, &look.token()?)?;
                answer.push(u8::from(look.held().is_some()));
                answer.extend(look.held().unwrap_or_default());
                Ok(Some(answer))
            }
            Self::Rewrite => {
                let mut reader = Reader::new(&body);
                let look = space.looked(reader.bytes()?)?;
                look.write(reader.take(reader.remaining())?).await
            }
            Self::Query => graph.query(&body, stop).await,
            Self::Then => {
                let mut reader = Reader::new(&body);
                let then = match Deadline::from_nanos(reader.read()?) {
                    Deadline::ZERO => graph.snapshot()?,
                    moment => graph.at(moment),
                };
                let found = then.query(reader.take(reader.remaining())?, stop).await?;
                let moment = then.moment().nanos().to_le_bytes();
                Ok(Some([&moment[..], &found.unwrap_or_default()].concat()))
            }
        }
    }
}

/// What answers bit by bit: `None` once it ended.
#[derive(Debug, Clone)]
pub(crate) enum Flow {
    Rows(Rows),
    Live(Live),
}

/// The tags of the questions of a live answer.
const VALUES: u8 = 0;
const ENTRIES: u8 = 1;
const GRAPH: u8 = 2;

impl Flowing {
    /// What `graph` answers `body` with. The questions of a live answer may be
    /// of other spaces, which `found` finds by their names.
    pub(crate) async fn begin<F>(
        self,
        graph: &Graph,
        body: &[u8],
        found: impl Fn(String) -> F,
    ) -> Result<Flow, Failure>
    where
        F: Future<Output = Result<Space, Failure>>,
    {
        if self == Self::Rows {
            return Ok(Flow::Rows(graph.stream(body)));
        }
        let live = Live::new(graph.space());
        let mut reader = Reader::new(body);
        while reader.remaining() > 0 {
            let (name, user) = (text(reader.bytes()?)?, text(reader.bytes()?)?);
            let (of, asked) = (reader.read::<u8>()?, reader.bytes()?);
            let space = found(name).await?;
            match of {
                VALUES => live.get_many(&space, asked)?,
                ENTRIES => live.range(&space, asked)?,
                GRAPH => {
                    let user = Some(user.as_str()).filter(|user| !user.is_empty());
                    live.query(&asker(space, user)?, asked)?;
                }
                other => return Err(oleaph_codec::DecodeError::Tag(other).into()),
            }
        }
        Ok(Flow::Live(live))
    }
}

fn text(bytes: &[u8]) -> Result<String, Failure> {
    let text = std::str::from_utf8(bytes).map_err(|error| Failure::invalid(&error))?;
    Ok(text.to_owned())
}

/// An answer that is on its way.
pub(crate) type Coming = Pin<Box<dyn Future<Output = Answer> + Send>>;

impl Flow {
    /// What comes next.
    pub(crate) fn next(&self) -> Coming {
        match self {
            Self::Rows(rows) => Box::pin(rows.next(Stop::never())),
            Self::Live(live) => Box::pin(live.next(Stop::never())),
        }
    }
}
