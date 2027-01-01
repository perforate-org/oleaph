//! Answers that are too long to be told at once.

use std::future::Future;
use std::mem;
use std::sync::Arc;

use oleaph_query::Statement;
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::failure::{Code, Failure};
use crate::frame::Answer;
use crate::ground;
use crate::ground::stop::Stop;
use crate::link::Joined;
use crate::link::asker::Asking;
use crate::space::Space;

/// How many pages, each of a mebibyte or so, are read before they are asked
/// for. The shards remember the moment that they are of for a while only, so
/// the reading does not wait for a program that is slower for a while.
const AHEAD: usize = 16;

/// The rows of an answer, a page at a time, all of them as of one moment.
#[derive(Debug, Clone)]
pub struct Rows {
    space: Space,
    asking: Asking,
    /// Whoever waits for its next page has it meanwhile.
    left: Arc<Mutex<Left>>,
}

/// What is still to be told.
#[derive(Debug)]
enum Left {
    /// All of what this frame asks for.
    Asked(Vec<u8>),
    /// What is read, and comes from here.
    Coming(mpsc::Receiver<Result<Vec<u8>, Failure>>),
    Nothing,
}

impl Rows {
    /// Those that `frame` asks the graph of `space` for, by `asking`.
    pub(crate) fn new(space: Space, asking: Asking, frame: &[u8]) -> Self {
        let left = Arc::new(Mutex::new(Left::Asked(frame.to_vec())));
        Self {
            space,
            asking,
            left,
        }
    }

    /// The next page as a frame, or nothing after the last. The first has the
    /// columns, though there may be no rows. Nothing is asked before it is, and
    /// nothing is read any more once one fails, `stop` comes or this is dropped.
    ///
    /// # Errors
    ///
    /// As [`Graph::query`](crate::Graph::query), when the statement changes the
    /// graph, and once a shard has forgotten the moment that the rows are of.
    pub fn next(&self, stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let left = mem::replace(&mut *self.left.lock(), Left::Nothing);
        let rows = self.clone();
        async move {
            let mut pages = match left {
                Left::Asked(asked) => rows.begin(asked)?,
                Left::Coming(pages) => pages,
                Left::Nothing => return Ok(None),
            };
            let came = stop.or(async { pages.recv().await.transpose() }, || true);
            let page = tokio::select! {
                biased;
                closed = rows.space.link().closed() => return Err(closed),
                page = came => page?,
            };
            if page.is_some() {
                *rows.left.lock() = Left::Coming(pages);
            }
            Ok(page)
        }
    }

    /// Reads nothing any more.
    pub fn close(&self) {
        *self.left.lock() = Left::Nothing;
    }

    fn begin(&self, asked: Vec<u8>) -> Result<mpsc::Receiver<Result<Vec<u8>, Failure>>, Failure> {
        let joined = self.space.joined()?;
        let (pages, coming) = mpsc::channel(AHEAD);
        let (rows, told) = (self.clone(), pages.clone());
        ground::apart(async move {
            let read = tokio::select! {
                biased;
                () = pages.closed() => return,
                read = rows.read(&joined, &asked, &told) => read,
            };
            if let Err(failure) = joined.explained(read).await {
                // Nobody may wait for it any more.
                let _heard = pages.send(Err(failure)).await;
            }
        });
        Ok(coming)
    }

    /// Tells `pages` each of those that the frame `asked` asks for.
    async fn read(
        &self,
        joined: &Joined,
        asked: &[u8],
        pages: &mpsc::Sender<Result<Vec<u8>, Failure>>,
    ) -> Result<(), Failure> {
        let asked = Statement::decode(asked)?;
        let queries = self.asking.queries(joined.client(), joined.names());
        let paging = asked.answered(async |within, text, parameters| {
            let queries = queries.within(within);
            let paging = queries.paged(self.space.id(), text, parameters).await?;
            Ok::<_, Failure>(paging)
        });
        let mut paging = Box::pin(paging).await?;
        while let Some(page) = Box::pin(paging.next()).await? {
            let page = oleaph_query::frame::answer(&page)?;
            let gone = |_| Failure::new(Code::Closed, &"nobody waits for the rows");
            pages.send(Ok(page)).await.map_err(gone)?;
        }
        Ok(())
    }
}
