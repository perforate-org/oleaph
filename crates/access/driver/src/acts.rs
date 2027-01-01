//! What a program asks of a space by name, in bytes, as one that speaks HTTP
//! with a node does, and one whose client runs as WebAssembly.

use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::Deadline;

use crate::failure::Failure;
use crate::frame::{Answer, Coming};
use crate::graph::{Graph, Rows};
use crate::ground;
use crate::ground::stop::{Stop, Stopper};
use crate::live::Live;

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Act {
    /// The value of the key that the body is.
    Get,
    /// The same, after how much longer it is there.
    Expiring,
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

/// What a request asks for whose answer goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Flowing {
    /// The rows of the statement that the body is.
    Rows,
    /// The questions of the body, again whenever an answer changes.
    Live,
}

/// Any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asked {
    /// Is answered at once.
    Once(Act),
    /// Is answered bit by bit.
    Flowing(Flowing),
    /// A transaction, whose messages [`Transaction::asked`](crate::Transaction::asked) reads.
    Transact,
}

/// There is nothing of the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node knows no such request: is the client of a later release?")]
#[non_exhaustive]
pub struct Unheard;

impl FromStr for Asked {
    type Err = Unheard;

    fn from_str(name: &str) -> Result<Self, Unheard> {
        Ok(Self::Once(match name {
            "get" => Act::Get,
            "expiring" => Act::Expiring,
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
    ///
    /// # Errors
    ///
    /// As what it asks the space or its graph for.
    pub async fn answer(self, graph: Graph, body: Vec<u8>) -> Answer {
        let (stopper, stop) = Stop::new();
        let _waiting = Waiting(Some(stopper));
        // Its type is deeper than the compiler looks into, unless it is hidden.
        let run: Coming = Box::pin(self.run(graph, body, stop));
        ground::to_end(run).await
    }

    async fn run(self, graph: Graph, body: Vec<u8>, stop: Stop) -> Answer {
        match self {
            Self::Get => graph.whole()?.get(&body).await,
            Self::Expiring => graph.whole()?.get_expiring(&body).await,
            Self::Values => graph.whole()?.get_many(&body).await,
            Self::Range => graph.whole()?.range(&body, stop).await,
            Self::Page => graph.whole()?.page(&body).await,
            Self::Write => graph.whole()?.write(&body).await,
            Self::Look => {
                let look = graph.whole()?.look(&body).await?;
                let mut answer = Vec::new();
                put_bytes(&mut answer, &look.token()?)?;
                answer.push(u8::from(look.held().is_some()));
                answer.extend(look.held().unwrap_or_default());
                Ok(Some(answer))
            }
            Self::Rewrite => {
                let mut reader = Reader::new(&body);
                let look = graph.whole()?.looked(reader.bytes()?)?;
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
#[non_exhaustive]
pub enum Flow {
    /// The pages of a long answer.
    Rows(Rows),
    /// Answers that are told again.
    Live(Live),
}

/// The tags of the questions of a live answer.
const VALUES: u8 = 0;
const ENTRIES: u8 = 1;
const GRAPH: u8 = 2;

/// What is asked of one graph, whose answer is told again.
#[derive(Debug)]
pub struct Question<'body> {
    space: &'body str,
    user: Option<&'body str>,
    of: u8,
    asked: &'body [u8],
}

impl<'body> Question<'body> {
    /// Those of `body`, if they are `most` or fewer.
    ///
    /// # Errors
    ///
    /// When the body does not read, or has more.
    pub fn all(most: usize, body: &'body [u8]) -> Result<Vec<Self>, Failure> {
        let mut reader = Reader::new(body);
        let mut all = Vec::new();
        while reader.remaining() > 0 {
            if all.len() >= most {
                let why = format!("{most} questions are followed at once at most");
                return Err(Failure::rejected(&why));
            }
            let (space, user) = (text(reader.bytes()?)?, text(reader.bytes()?)?);
            all.push(Self {
                space,
                user: Some(user).filter(|user| !user.is_empty()),
                of: reader.read()?,
                asked: reader.bytes()?,
            });
        }
        Ok(all)
    }

    /// The name of the space whose graph is asked, and the principal of the user it is
    /// asked for, if it is for one.
    #[must_use]
    pub const fn whose(&self) -> (&'body str, Option<&'body str>) {
        (self.space, self.user)
    }

    /// Has `live` ask it of `graph` too.
    ///
    /// # Errors
    ///
    /// When it does not read, or is not of the graph alone as somebody sees it.
    pub fn follow(&self, live: &Live, graph: &Graph) -> Result<(), Failure> {
        match self.of {
            VALUES => live.get_many(graph.whole()?, self.asked),
            ENTRIES => live.range(graph.whole()?, self.asked),
            GRAPH => live.query(graph, self.asked),
            other => Err(DecodeError::Tag(other).into()),
        }
    }
}

fn text(bytes: &[u8]) -> Result<&str, Failure> {
    std::str::from_utf8(bytes).map_err(|error| Failure::invalid(&error))
}

impl Flow {
    /// What comes next.
    #[must_use]
    pub fn next(&self) -> Coming {
        match self {
            Self::Rows(rows) => Box::pin(rows.next(Stop::never())),
            Self::Live(live) => Box::pin(live.next(Stop::never())),
        }
    }
}
