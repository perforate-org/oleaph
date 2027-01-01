//! Answers that a program is given again whenever they change.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::failure::{Code, Failure};
use crate::frame::{self, Answer};
use crate::graph::Graph;
use crate::ground::stop::Stop;
use crate::link::Link;
use crate::link::kept::{Ask, Kept, Session};
use crate::link::told::Rows;
use crate::space::Space;

/// Some questions, whose answers are of one moment each time they are told.
#[derive(Debug, Clone)]
pub struct Live {
    link: Link,
    /// Those that are not followed yet.
    asked: Arc<Mutex<Vec<Ask>>>,
    /// Whoever waits for its next answers has it meanwhile.
    following: Arc<Mutex<Option<Following>>>,
}

/// What is followed.
#[derive(Debug)]
struct Following {
    session: Session,
    /// The answers that it was told last, by their places.
    told: BTreeMap<usize, Arc<Rows>>,
    /// It hears of changes for as long as somebody follows something.
    _kept: Arc<Kept>,
}

impl Following {
    /// The answers that are others than were told before.
    async fn next(&mut self) -> Answer {
        loop {
            let changed = self.session.next().await.changed;
            if changed.is_empty() {
                // They still stand.
                continue;
            }
            let mut out = Vec::new();
            for place in changed {
                self.tell(place, &mut out)?;
            }
            return Ok(Some(out));
        }
    }

    /// Appends what there is to be told of the answer at `place`.
    fn tell(&mut self, place: usize, out: &mut Vec<u8>) -> Result<(), Failure> {
        let Some(answer) = self.session.answer(&place) else {
            return Ok(());
        };
        let answer = Arc::clone(answer.as_ref().map_err(Clone::clone)?);
        let last = self.told.insert(place, Arc::clone(&answer));
        let mut told = Vec::new();
        answer.tell(&last.unwrap_or_default(), &mut told)?;
        frame::put_placed(out, place, &told)?;
        Ok(())
    }
}

impl Live {
    /// None yet, of the cluster that `space` is in.
    #[must_use]
    pub fn new(space: &Space) -> Self {
        Self {
            link: space.link().clone(),
            asked: Arc::default(),
            following: Arc::default(),
        }
    }

    /// None yet, of the cluster that the space of `graph` is in.
    #[must_use]
    pub fn beside(graph: &Graph) -> Self {
        Self::new(graph.space())
    }

    /// Asks what the keys of the frame `keys` hold in `space`, too.
    ///
    /// # Errors
    ///
    /// When the frame does not read, or the space is of another client.
    pub fn get_many(&self, space: &Space, keys: &[u8]) -> Result<(), Failure> {
        self.ask(space, Ask::values(space.id(), keys)?)
    }

    /// Asks for the entries of the window of the frame `asked` in `space`, too.
    ///
    /// # Errors
    ///
    /// When the frame does not read, or the space is of another client.
    pub fn range(&self, space: &Space, asked: &[u8]) -> Result<(), Failure> {
        self.ask(space, Ask::entries(space.id(), asked)?)
    }

    /// Asks what the statement of the frame `asked` finds in `graph`, too.
    ///
    /// # Errors
    ///
    /// As [`Self::get_many`], and when the statement changes the graph.
    pub fn query(&self, graph: &Graph, asked: &[u8]) -> Result<(), Failure> {
        let space = graph.space();
        self.ask(space, Ask::graph(space.id(), graph.asker(), asked)?)
    }

    fn ask(&self, space: &Space, ask: Ask) -> Result<(), Failure> {
        if !self.link.is_same(space.link()) {
            let why = "what is followed together is asked through one client";
            return Err(Failure::new(Code::InvalidArgument, &why));
        }
        self.asked.lock().push(ask);
        Ok(())
    }

    /// Those answers that are others than were told before, all of them at
    /// first, as a frame: each after its place among the questions, in the
    /// order they were asked in, by what differs from the one told last
    /// ([`Rows::tell`]). It waits until there is one, `stop` comes, or
    /// the cluster is left. One that is slow to ask misses the answers
    /// between, not the last. One that is stopped follows nothing any more, so
    /// the next is told all of them again.
    ///
    /// # Errors
    ///
    /// When a question has no answer. That nobody answers for a while is no
    /// reason.
    pub fn next(&self, stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let live = self.clone();
        async move {
            let changed = stop.or(live.changed(), || true);
            tokio::select! {
                biased;
                closed = live.link.closed() => Err(closed),
                came = changed => came,
            }
        }
    }

    /// Follows nothing any more: the leaders need not watch for it.
    pub fn close(&self) {
        let _followed = self.following.lock().take();
    }

    async fn changed(&self) -> Answer {
        let followed = self.following.lock().take();
        let mut following = match followed {
            Some(following) => following,
            None => self.begin()?,
        };
        let came = following.next().await?;
        *self.following.lock() = Some(following);
        Ok(came)
    }

    fn begin(&self) -> Result<Following, Failure> {
        let kept = self.link.joined()?.kept()?;
        let mut session = kept.session();
        for (place, ask) in self.asked.lock().iter().enumerate() {
            session.follow(place, ask.clone());
        }
        Ok(Following {
            session,
            told: BTreeMap::new(),
            _kept: kept,
        })
    }
}
