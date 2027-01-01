//! What a request asks of a space.

use std::pin::Pin;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_driver::{Answer, Failure, Graph, Live, Rows, Space, Stop, Stopper};
use oleaph_storage::{Deadline, Delivery, MOST_AHEAD};

use crate::pass::{AHEAD, Who};

/// Someone who did not sign in, as a program says it for whom it asks.
const NOBODY: &str = "nobody";

/// The most questions that a page follows by one request, as over `/_live`.
const FOLLOWED: usize = 100;

/// How many bytes name a request that is made once: when it is over, and what
/// is drawn for it.
const ONCE: usize = 8 + 16;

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

/// The graph of `space`, as `who` asks for it: a program for `user`, if that
/// says one, and anybody else for themselves.
pub(crate) fn graph(space: Space, who: Who, user: Option<&str>) -> Result<Graph, Failure> {
    let graph = Graph::new(space);
    match (who, user) {
        (Who::Client, None) => Ok(graph),
        (Who::Client, Some(user)) => graph.for_user((user != NOBODY).then_some(user)),
        (Who::User(user, _), None) => Ok(graph.as_user(Some(user))),
        (Who::Nobody, None) => Ok(graph.as_user(None)),
        (Who::User(..) | Who::Nobody, Some(_)) => {
            Err(Failure::rejected(&"a user asks for themselves alone"))
        }
    }
}

/// How the request of `user` to `space` is known when it comes again, by the
/// bytes `once` that it goes by, at the moment `now`: a browser sends one again
/// whose connection it lost.
pub(crate) fn once(
    (user, space): (Principal, &str),
    once: &[u8],
    now: Deadline,
) -> Result<Delivery, Failure> {
    let once: &[u8; ONCE] = once.try_into().map_err(|_| DecodeError::Invalid)?;
    let until = Reader::new(once).read().map(Deadline::from_millis)?;
    // Whoever is late does not know whether it was made, nor does the shard.
    if until <= now || until > now.after(MOST_AHEAD).after(AHEAD) {
        let why = "the request is over: is the clock of the browser wrong?";
        return Err(Failure::rejected(&why));
    }
    let mut named = b"oleaph 2026-12 http user\0".to_vec();
    put_bytes(&mut named, user.as_bytes())?;
    put_bytes(&mut named, space.as_bytes())?;
    named.extend(once);
    Ok(Delivery::of(&named, until))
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
        match self {
            Self::Get => graph.whole()?.get(&body).await,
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
pub(crate) enum Flow {
    Rows(Rows),
    Live(Live),
}

/// The tags of the questions of a live answer.
const VALUES: u8 = 0;
const ENTRIES: u8 = 1;
const GRAPH: u8 = 2;

/// What is asked of one graph, whose answer is told again.
pub(crate) struct Question<'body> {
    space: &'body str,
    user: Option<&'body str>,
    of: u8,
    asked: &'body [u8],
}

impl<'body> Question<'body> {
    /// Those of `body`, which `who` asks.
    pub(crate) fn all(who: Who, body: &'body [u8]) -> Result<Vec<Self>, Failure> {
        let mut reader = Reader::new(body);
        let mut all = Vec::new();
        while reader.remaining() > 0 {
            if who != Who::Client && all.len() >= FOLLOWED {
                let why = format!("a page follows {FOLLOWED} questions at once at most");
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

    /// The name of the space whose graph is asked, and for which user, as
    /// [`graph`] takes them.
    pub(crate) const fn whose(&self) -> (&'body str, Option<&'body str>) {
        (self.space, self.user)
    }

    /// Has `live` ask it of `graph` too.
    pub(crate) fn follow(&self, live: &Live, graph: &Graph) -> Result<(), Failure> {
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_crypto::Principal;
    use oleaph_storage::{Deadline, MOST_AHEAD};

    use super::{AHEAD, once};

    const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);

    /// What a request goes by that is over at `until`, for which `drawn` was drawn.
    fn by(until: Deadline, drawn: u8) -> Vec<u8> {
        [&until.millis().to_le_bytes()[..], &[drawn; 16]].concat()
    }

    #[test]
    fn a_request_is_the_same_only_as_itself() {
        let [ann, bob] = ["ann", "bob"].map(Principal::of_user);
        let until = NOW.after(Duration::from_secs(60));
        let first = once((ann, "notes"), &by(until, 1), NOW).unwrap();
        assert_eq!(first.until(), until);
        assert_eq!(once((ann, "notes"), &by(until, 1), NOW), Ok(first));
        for (whose, named) in [
            ((bob, "notes"), by(until, 1)),
            ((ann, "games"), by(until, 1)),
            ((ann, "notes"), by(until, 2)),
            ((ann, "notes"), by(until.after(Duration::from_secs(1)), 1)),
        ] {
            assert_ne!(once(whose, &named, NOW).unwrap().id(), first.id());
        }
    }

    #[test]
    fn a_request_is_known_for_no_longer_than_one_that_is_signed() {
        let ann = Principal::of_user("ann");
        let at = |until| once((ann, "notes"), &by(until, 1), NOW).is_ok();
        let last = NOW.after(MOST_AHEAD).after(AHEAD);
        assert!(at(last) && !at(last.after(Duration::from_millis(1))));
        assert!(!at(NOW) && at(NOW.after(Duration::from_millis(1))));
        assert!(once((ann, "notes"), &[0; 23], NOW).is_err());
    }
}
