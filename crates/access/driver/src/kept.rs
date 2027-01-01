//! What answers the questions that a program follows, and keeps the answers.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::thread::available_parallelism;

use futures_util::FutureExt as _;
use oleaph_client::{Client, Shards, Snapshot};
use oleaph_live::{Found, Keeper, Listening, Source, Unfound};
use oleaph_net::{Quic, Wall};
use oleaph_query::{Known, Statement};
use oleaph_sdk::Raw;
use oleaph_shard::SpaceId;
use tokio::task::AbortHandle;

use crate::asker::Asker;
use crate::failure::{Code, Failure};
use crate::frame;

/// What a cluster is asked through.
type Reached = Arc<Client<Quic, Wall>>;

/// The questions that one loop of a program follows, by their places.
pub(crate) type Session = oleaph_live::Session<Reached, Reader, usize>;

/// A question: of a space, in the bytes that the language laid out.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Ask {
    space: SpaceId,
    of: Of,
    frame: Arc<[u8]>,
}

/// What a frame asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Of {
    /// What some keys hold.
    Values,
    /// The entries of a window.
    Entries,
    /// What a statement finds in the graph, as somebody sees it.
    Graph(Asker),
}

impl Ask {
    /// For what the keys of `frame` hold in `space`.
    ///
    /// # Errors
    ///
    /// When the frame does not read.
    pub(crate) fn values(space: SpaceId, frame: &[u8]) -> Result<Self, Failure> {
        let _keys = frame::keys(frame)?;
        Ok(Self::new(space, Of::Values, frame))
    }

    /// For the entries of the window of `frame` in `space`.
    ///
    /// # Errors
    ///
    /// As [`Self::values`].
    pub(crate) fn entries(space: SpaceId, frame: &[u8]) -> Result<Self, Failure> {
        let _window = frame::window(frame)?;
        Ok(Self::new(space, Of::Entries, frame))
    }

    /// For what the statement of `frame` finds in the graph of `space`, as
    /// `asker` sees it.
    ///
    /// # Errors
    ///
    /// As [`Self::values`], and when the statement changes the graph.
    pub(crate) fn graph(space: SpaceId, asker: Asker, frame: &[u8]) -> Result<Self, Failure> {
        if !Statement::decode(frame)?.only_reads() {
            let why = "only what reads can be followed: this changes the graph";
            return Err(Failure::new(Code::InvalidArgument, &why));
        }
        Ok(Self::new(space, Of::Graph(asker), frame))
    }

    fn new(space: SpaceId, of: Of, frame: &[u8]) -> Self {
        let frame = frame.into();
        Self { space, of, frame }
    }

    /// What it comes to by what `shards` hold as of their moment, as a frame.
    async fn answer<S: Shards>(&self, shards: &S, known: &Arc<Known>) -> Result<Vec<u8>, Failure> {
        let snapshot = Snapshot::now(shards, self.space);
        Ok(match self.of {
            Of::Values => {
                let keys = frame::keys(&self.frame)?;
                let keys = keys.iter().map(Raw::as_bytes).map(<[u8]>::to_vec);
                let held = snapshot.values(keys).await;
                frame::values(&held.map_err(Failure::of_read)?)?
            }
            Of::Entries => {
                let window = frame::window(&self.frame)?;
                let entries = snapshot.window(&window).await;
                frame::entries(&entries.map_err(Failure::of_read)?)?
            }
            Of::Graph(asker) => {
                let statement = Statement::decode(&self.frame)?;
                let queries = asker.queries(shards, known);
                let answer = statement.answered(async |within, text, parameters| {
                    let queries = queries.within(within);
                    // As a type of its own it is deeper than the compiler looks.
                    let answer = queries.read(self.space, text, parameters).boxed();
                    answer.await.map_err(Failure::of_query)
                });
                oleaph_query::frame::answer(&answer.await?)?
            }
        })
    }
}

/// Answers questions through a client.
#[derive(Debug)]
pub(crate) struct Reader {
    client: Reached,
    known: Arc<Known>,
}

impl Source<Reached> for Reader {
    type Ask = Ask;
    type Answer = Result<Vec<u8>, Failure>;

    async fn answer(
        &self,
        ask: &Ask,
        shards: &Listening<'_, Reached>,
    ) -> Result<Found<Self::Answer>, Unfound> {
        let answer = match ask.answer(shards, &self.known).await {
            Ok(answer) => Ok(answer),
            Err(failure) => Err(failure.explained(&self.client).await),
        };
        if answer.as_ref().is_err_and(Failure::is_passing) {
            return Err(Unfound::new());
        }
        Ok(Found::new(answer))
    }
}

/// The answers that a program follows through one client, and what hears of
/// changes for them, until this is dropped.
#[derive(Debug)]
pub(crate) struct Kept {
    keeper: Arc<Keeper<Reached, Reader>>,
    listening: AbortHandle,
}

impl Kept {
    /// What is read through `client`, by the names that are `known`: none yet.
    /// It is to be called on Tokio's threads.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub(crate) fn new(client: &Reached, known: Arc<Known>) -> Result<Self, Failure> {
        let reader = Reader {
            client: Arc::clone(client),
            known,
        };
        let cores = available_parallelism().unwrap_or(NonZeroUsize::MIN);
        let keeper = Keeper::new(Arc::clone(client), reader, cores);
        let keeper = Arc::new(keeper.map_err(|error| Failure::new(Code::Io, &error))?);
        let heard = Arc::clone(&keeper);
        let listening = tokio::spawn(async move { heard.listen().await }).abort_handle();
        Ok(Self { keeper, listening })
    }

    /// One more loop, which follows nothing yet.
    pub(crate) fn session(&self) -> Session {
        Session::new(Arc::clone(&self.keeper))
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.listening.abort();
    }
}
