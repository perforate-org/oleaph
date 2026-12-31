//! A transaction of a space, which a language's client runs.
//!
//! It lives on a task of its own, which does what it is asked to in order, and
//! ends with the handle to it: one dropped before it commits wrote nothing.
//! What the program writes goes with its next read, or with the commit: a write
//! alone is no call.

use std::future::Future;
use std::sync::Arc;

use oleaph_client::{Across, Coordinator, Error, Transacted};
use oleaph_codec::DecodeError;
use oleaph_net::{Quic, Wall};
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Window, WriteBatch};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};

use crate::failure::{Code, Failure};
use crate::frame::{self, Answer};
use crate::link::Joined;

/// The transaction as the client's.
type Under<'shards> = Across<'shards, Arc<oleaph_client::Client<Quic, Wall>>>;

/// What a transaction is asked to do.
#[derive(Debug)]
enum Act {
    /// Read what some keys hold.
    Get(Vec<Vec<u8>>),
    /// Read the entries of a window.
    Range(Window),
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
        act: Result<Act, DecodeError>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        let asked = frame::plain(writes).and_then(|batch| Ok((batch, act?)));
        let (answer, answered) = oneshot::channel();
        let ended = || Failure::new(Code::InvalidArgument, &"the transaction has ended");
        // Sent here, so that calls are done in the order they are made in.
        let sent = asked.map_err(Failure::from).and_then(|(batch, does)| {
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
                drop(tokio::spawn(run(start)));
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
        self.ask(writes, keys.map(Act::Get))
    }

    /// The entries the window of the frame `asked` asks for, as a frame, once
    /// the frame `writes` is written.
    pub fn range(
        &self,
        writes: &[u8],
        asked: &[u8],
    ) -> impl Future<Output = Answer> + Send + use<> {
        self.ask(writes, frame::window(asked).map(Act::Range))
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
}

/// Does what is asked of a transaction, until it ends.
async fn run(start: Start) {
    let Start {
        joined,
        space,
        mut asked,
    } = start;
    let mut across = Coordinator::new(joined.client()).begin(space);
    while let Some(Ask {
        writes,
        act,
        answer,
    }) = asked.recv().await
    {
        let written = across.write_in(space, &writes).await;
        let came = match (written, act) {
            (Err(error), _) => Err(unread(error)),
            (Ok(()), Act::Get(keys)) => values(&mut across, space, keys).await,
            (Ok(()), Act::Range(window)) => entries(&mut across, space, &window).await,
            (Ok(()), Act::Commit) => {
                let came = ended(if across.writes() {
                    across.try_commit().await
                } else {
                    across.try_verify().await
                });
                let _told = answer.send(joined.explained(came).await);
                return;
            }
            (Ok(()), Act::Verify) => {
                let came = ended(across.try_verify().await);
                let _told = answer.send(joined.explained(came).await);
                return;
            }
        };
        let _told = answer.send(joined.explained(came).await);
    }
}

async fn values(across: &mut Under<'_>, space: SpaceId, keys: Vec<Vec<u8>>) -> Answer {
    let held = across.get_many_in(space, keys).await.map_err(unread)?;
    Ok(Some(frame::values(&held)?))
}

async fn entries(across: &mut Under<'_>, space: SpaceId, window: &Window) -> Answer {
    let found = across.window_in(space, window).await.map_err(unread)?;
    Ok(Some(frame::entries(&found)?))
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

/// How a read failed. Where the shard has moved on since the transaction
/// began, or another is in the way, running it again may do.
fn unread(error: Error) -> Failure {
    let again = matches!(
        error,
        Error::Misrouted(_)
            | Error::Refused(
                Abort::Unreadable(_)
                    | Abort::Locked { .. }
                    | Abort::Held { .. }
                    | Abort::Crowded
                    | Abort::Starting
            )
    );
    if again {
        Failure::new(Code::Conflict, &error)
    } else {
        error.into()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::{Error, Transacted};
    use oleaph_storage::{Abort, Barred, Version};

    use super::{ended, unread};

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

    #[test]
    fn a_read_refused_is_run_again_and_one_unanswered_is_not() {
        assert_eq!(unread(Error::Refused(Abort::Crowded)).code(), "conflict");
        assert_eq!(unread(Error::Unanswered).code(), "unavailable");
    }
}
