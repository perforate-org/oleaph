//! Where requests wait for the one thread that computes the model.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, mpsc},
    task::{Context, Poll},
    thread,
};

use oleaph_canon::{Asked, Digest, Ended, Engine, Failed, Refused, Ticket, Token, Writer, Wrote};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc as tokens};

/// How an answer goes on.
#[derive(Debug)]
pub(crate) enum News {
    /// With these tokens, the last of which may end it: why, and the digest of
    /// all that the model computed for it.
    Tokens(Vec<Token>, Option<(Ended, Digest)>),
    /// It was not taken.
    Refused(Refused),
    /// Not at all: the machine failed.
    Failed(Failed),
}

/// A request, and where its answer goes.
struct Order {
    asked: Asked,
    to: tokens::UnboundedSender<News>,
}

/// Takes requests for a model.
#[derive(Debug)]
pub struct Desk {
    orders: mpsc::Sender<Order>,
    room: Arc<Semaphore>,
    context: usize,
}

/// An answer that is being written: nobody goes on with it once it is dropped.
#[derive(Debug)]
pub(crate) struct Answer {
    news: tokens::UnboundedReceiver<News>,
    _room: OwnedSemaphorePermit,
}

/// As many requests wait as may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Crowded;

impl Desk {
    /// Starts a thread that computes with `engine` for as long as the desk is
    /// there. At most `most` requests are answered or wait at once.
    ///
    /// # Errors
    ///
    /// If the system starts no thread.
    pub fn open<E: Engine + Send + 'static>(engine: E, most: usize) -> io::Result<Self> {
        let (orders, coming) = mpsc::channel();
        let context = engine.context();
        let _running = thread::Builder::new()
            .name("model".to_owned())
            .spawn(move || write(Writer::new(engine), &coming))?;
        Ok(Self {
            orders,
            room: Arc::new(Semaphore::new(most)),
            context,
        })
    }

    /// The most tokens that a text may have.
    pub(crate) const fn context(&self) -> usize {
        self.context
    }

    /// Has a request answered.
    ///
    /// # Errors
    ///
    /// If too many wait.
    pub(crate) fn ask(&self, asked: Asked) -> Result<Answer, Crowded> {
        let room = Arc::clone(&self.room).try_acquire_owned();
        let room = room.map_err(|_| Crowded)?;
        let (to, news) = tokens::unbounded_channel();
        // If the thread is gone, so is `to`, and the answer says so.
        let _sent = self.orders.send(Order { asked, to });
        Ok(Answer { news, _room: room })
    }
}

impl Answer {
    /// What is next: nothing after the end, or if the thread stopped.
    pub(crate) fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<News>> {
        self.news.poll_recv(cx)
    }
}

/// Where the answers go that are being written.
type Open = HashMap<Ticket, tokens::UnboundedSender<News>>;

/// Tells how an answer went on.
fn tell(wrote: &Wrote, open: &mut Open) {
    let end = wrote.end();
    if let Some(to) = open.get(&wrote.ticket()) {
        let _gone = to.send(News::Tokens(wrote.tokens().to_vec(), end));
    }
    if end.is_some() {
        let _done = open.remove(&wrote.ticket());
    }
}

/// Writes what `orders` asks for until the desk is gone.
fn write<E: Engine>(mut writer: Writer<E>, orders: &mpsc::Receiver<Order>) {
    let mut open = Open::new();
    loop {
        // With nothing else to do, it waits for the next.
        let first = if writer.is_idle() {
            match orders.recv() {
                Ok(order) => Some(order),
                Err(mpsc::RecvError) => return,
            }
        } else {
            None
        };
        for Order { asked, to } in first.into_iter().chain(orders.try_iter()) {
            match writer.ask(asked) {
                Ok(ticket) => drop(open.insert(ticket, to)),
                Err(refused) => drop(to.send(News::Refused(refused))),
            }
        }
        open.retain(|&ticket, to| {
            let gone = to.is_closed();
            if gone {
                writer.forget(ticket);
            }
            !gone
        });
        match writer.step() {
            Ok(wrote) => wrote.iter().for_each(|wrote| tell(wrote, &mut open)),
            Err(failed) => {
                for (_, to) in open.drain() {
                    let _gone = to.send(News::Failed(failed.clone()));
                }
            }
        }
    }
}
