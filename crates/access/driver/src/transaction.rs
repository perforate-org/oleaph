//! A transaction of a space, which a language's client runs.
//!
//! It lives on a task of its own, which does what it is asked to in order, and
//! ends with the handle to it: one dropped before it commits wrote nothing.
//! What the program writes goes with its next read, or with the commit: a write
//! alone is no call.
//!
//! Its keys and its graph are read and changed apart, and come together as it
//! commits: only then is it told whether all of it stood at one moment.

use std::future::Future;
use std::sync::Arc;

use oleaph_client::{Across, Coordinator, Error, Transacted};
use oleaph_codec::{DecodeError, Reader};
use oleaph_query::Statement;
use oleaph_sdk::Raw;
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Window, WriteBatch};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};

use crate::failure::{Code, Failure};
use crate::frame::{self, Answer, Coming};
use crate::ground;
use crate::link::Joined;
use crate::link::asker::Reached;

/// The tags of what is asked of a transaction.
const VALUES: u8 = 0;
const RANGE: u8 = 1;
const QUERY: u8 = 2;
const COMMIT: u8 = 3;
const VERIFY: u8 = 4;

/// The transaction as the client's.
type Under<'shards> = Across<'shards, Reached>;

/// Its queries.
type UnderGraph<'shards> = oleaph_query::Transaction<'shards, Reached>;

/// What a transaction is asked to do.
#[derive(Debug)]
enum Act {
    /// Read what some keys hold.
    Get(Vec<Vec<u8>>),
    /// Read the entries of a window.
    Range(Window),
    /// Do to its graph what a statement says.
    Graph(Box<Statement>),
    /// Write all it wrote, if what it read still stands, and end.
    Commit,
    /// Tell whether what it read stood at one moment, and end.
    Verify,
}

/// A call of a transaction: first it writes, then it acts.
#[derive(Debug)]
struct Ask {
    writes: WriteBatch,
    act: Act,
    answer: oneshot::Sender<Answer>,
}

/// A transaction under way. A call that fails as `conflict` says that it is to
/// be run again, from the start.
#[derive(Debug, Clone)]
pub struct Transaction {
    asks: mpsc::UnboundedSender<Ask>,
    /// What it runs, until a call starts it.
    start: Arc<Mutex<Option<Start>>>,
}

/// What a transaction runs on.
#[derive(Debug)]
struct Start {
    joined: Arc<Joined>,
    space: SpaceId,
    asked: mpsc::UnboundedReceiver<Ask>,
}

impl Transaction {
    /// One of `space`, which begins on the runtime its first call is awaited on.
    pub(crate) fn new(joined: Arc<Joined>, space: SpaceId) -> Self {
        let (asks, asked) = mpsc::unbounded_channel();
        let start = Start {
            joined,
            space,
            asked,
        };
        Self {
            asks,
            start: Arc::new(Mutex::new(Some(start))),
        }
    }

    /// Writes the frame `writes`, then does what `act` says.
    fn ask(
        &self,
        writes: &[u8],
        act: Result<Act, Failure>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        let asked = frame::plain(writes).map_err(Failure::from);
        let asked = asked.and_then(|batch| Ok((batch, act?)));
        let (answer, answered) = oneshot::channel();
        let ended = || Failure::new(Code::InvalidArgument, &"the transaction has ended");
        // Sent here, so that calls are done in the order they are made in.
        let sent = asked.and_then(|(batch, does)| {
            let ask = Ask {
                writes: batch,
                act: does,
                answer,
            };
            self.asks.send(ask).map_err(|_| ended())
        });
        let start = Arc::clone(&self.start);
        async move {
            sent?;
            let start = start.lock().take();
            if let Some(start) = start {
                ground::apart(run(start));
            }
            answered.await.map_err(|_| ended())?
        }
    }

    /// The values the keys of the frame `keys` hold, as a frame, once the frame
    /// `writes` is written.
    pub fn get_many(
        &self,
        writes: &[u8],
        keys: &[u8],
    ) -> impl Future<Output = Answer> + Send + use<> {
        let keys = frame::keys(keys);
        let keys = keys.map(|keys| keys.iter().map(|key| key.as_bytes().to_vec()).collect());
        self.ask(writes, keys.map(Act::Get).map_err(Into::into))
    }

    /// The entries the window of the frame `asked` asks for, as a frame, once
    /// the frame `writes` is written.
    pub fn range(
        &self,
        writes: &[u8],
        asked: &[u8],
    ) -> impl Future<Output = Answer> + Send + use<> {
        self.ask(
            writes,
            frame::window(asked).map(Act::Range).map_err(Into::into),
        )
    }

    /// What the statement of the frame `asked` comes to on the graph as the
    /// transaction changed it, as a frame, once the frame `writes` is written.
    /// One that fails changes nothing, and the transaction goes on.
    pub fn query(
        &self,
        writes: &[u8],
        asked: &[u8],
    ) -> impl Future<Output = Answer> + Send + use<> {
        let asked = Statement::decode(asked).map_err(Into::into);
        self.ask(writes, asked.map(|asked| Act::Graph(Box::new(asked))))
    }

    /// Writes the frame `writes` too, and commits all it wrote, or none.
    pub fn commit(&self, writes: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        self.ask(writes, Ok(Act::Commit))
    }

    /// Ends it without a write. It fails as `conflict` when what was read never
    /// stood at one moment: what the program made of it then means nothing.
    pub fn verify(&self) -> impl Future<Output = Answer> + Send + use<> {
        self.ask(&[], Ok(Act::Verify))
    }

    /// What `message` asks: the call's number, what it does, the writes before
    /// it, length prefixed, and what it asks for.
    ///
    /// # Errors
    ///
    /// When it does not read.
    pub fn asked(&self, message: &[u8]) -> Result<(u32, Coming), DecodeError> {
        let mut reader = Reader::new(message);
        let (id, act) = (reader.read()?, reader.read::<u8>()?);
        let writes = reader.bytes()?;
        let rest = reader.take(reader.remaining())?;
        let coming: Coming = match act {
            VALUES => Box::pin(self.get_many(writes, rest)),
            RANGE => Box::pin(self.range(writes, rest)),
            QUERY => Box::pin(self.query(writes, rest)),
            COMMIT => Box::pin(self.commit(writes)),
            VERIFY => Box::pin(self.verify()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok((id, coming))
    }
}

/// Does what is asked of a transaction, until it ends.
async fn run(start: Start) {
    let Start {
        joined,
        space,
        mut asked,
    } = start;
    let mut across = Coordinator::new(joined.client()).begin(space);
    let queries = joined.names().queries(joined.client());
    let mut graph = None;
    let mut wrote = Vec::new();
    while let Some(Ask {
        writes,
        act,
        answer,
    }) = asked.recv().await
    {
        wrote.extend(writes.ops().iter().map(|op| Raw::new(op.key())));
        let written = across.write_in(space, &writes).await;
        let came = match (written, act) {
            (Err(error), _) => Err(Failure::of_read(error)),
            (Ok(()), Act::Get(keys)) => values(&mut across, space, keys).await,
            (Ok(()), Act::Range(window)) => entries(&mut across, space, &window).await,
            (Ok(()), Act::Graph(statement)) => {
                let graph = graph.get_or_insert_with(|| queries.begin(space));
                Box::pin(found(graph, &statement)).await
            }
            (Ok(()), Act::Commit) => {
                let came = match graph {
                    Some(graph) => Box::pin(graph.commit_with(across))
                        .await
                        .map_err(Failure::of_query)
                        .map(|()| None),
                    None if across.writes() => ended(across.try_commit().await),
                    None => ended(across.try_verify().await),
                };
                joined.wrote(space, &wrote);
                let _told = answer.send(joined.explained(came).await);
                return;
            }
            (Ok(()), Act::Verify) => {
                let came = match graph {
                    Some(graph) => Box::pin(graph.verify_with(across))
                        .await
                        .map_err(Failure::of_query)
                        .map(|()| None),
                    None => ended(across.try_verify().await),
                };
                let _told = answer.send(joined.explained(came).await);
                return;
            }
        };
        let _told = answer.send(joined.explained(came).await);
    }
}

async fn values(across: &mut Under<'_>, space: SpaceId, keys: Vec<Vec<u8>>) -> Answer {
    let held = across
        .get_many_in(space, keys)
        .await
        .map_err(Failure::of_read)?;
    Ok(Some(frame::values(&held)?))
}

async fn entries(across: &mut Under<'_>, space: SpaceId, window: &Window) -> Answer {
    let found = across
        .window_in(space, window)
        .await
        .map_err(Failure::of_read)?;
    Ok(Some(frame::entries(&found)?))
}

/// What `statement` comes to in `graph`, which is as it was if that fails.
async fn found(graph: &mut UnderGraph<'_>, statement: &Statement) -> Answer {
    let before = graph.save();
    let asked = statement.answered(async |within, text, parameters| {
        if within.is_some() {
            let why = "a transaction is asked of all of a graph";
            return Err(Failure::new(Code::InvalidArgument, &why));
        }
        graph.ask(text, parameters).await.map_err(Failure::of_query)
    });
    match asked.await {
        Ok(answer) => {
            graph.release(before);
            Ok(Some(oleaph_query::frame::answer(&answer)?))
        }
        Err(failure) => {
            graph.back(before);
            Err(failure)
        }
    }
}

/// What a transaction that came out so answers.
fn ended(came: Result<Transacted, Error>) -> Answer {
    let failed = match came? {
        Transacted::Committed(_) => return Ok(None),
        Transacted::Aborted => Error::Contended,
        Transacted::Rejected => Error::TooLarge,
        Transacted::Barred(why) => Error::Refused(Abort::Barred(why)),
        Transacted::Unknown | _ => Error::Uncertain,
    };
    Err(failed.into())
}

#[cfg(test)]
mod tests {
    use oleaph_client::{Error, Transacted};
    use oleaph_storage::{Barred, Version};

    use super::ended;

    #[test]
    fn how_a_transaction_ends_names_its_kind() {
        for (came, code) in [
            (Transacted::Aborted, "conflict"),
            (Transacted::Rejected, "limit-exceeded"),
            (Transacted::Barred(Barred::Full), "limit-exceeded"),
            (Transacted::Unknown, "unknown-result"),
        ] {
            assert_eq!(ended(Ok(came)).unwrap_err().code(), code, "{came:?}");
        }
        assert_eq!(ended(Ok(Transacted::Committed(Version::ZERO))), Ok(None));
        let lost = ended(Err(Error::Unanswered)).unwrap_err();
        assert_eq!(lost.code(), "unavailable");
    }
}
