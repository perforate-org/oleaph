//! A space of a cluster joined, asked in bytes.

use std::future::Future;
use std::sync::Arc;

use oleaph_client::Direct;
use oleaph_meta::SpaceName;
use oleaph_sdk::{Raw, Watched};
use oleaph_shard::SpaceId;
use oleaph_storage::{KeyValue, Window};

use crate::failure::Failure;
use crate::frame::{self, Answer, Writes};
use crate::ground::stop::Stop;
use crate::link::{Joined, Link};
use crate::transaction::Transaction;

/// About how many bytes of keys and values a page holds.
const PAGE: u64 = 1 << 20;

/// A space of a cluster joined, whose keys and values are bytes.
#[derive(Debug, Clone)]
pub struct Space {
    link: Link,
    id: SpaceId,
    name: SpaceName,
}

impl Space {
    pub(crate) const fn new(link: Link, id: SpaceId, name: SpaceName) -> Self {
        Self { link, id, name }
    }

    pub(crate) const fn link(&self) -> &Link {
        &self.link
    }

    /// What it is called.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub(crate) const fn id(&self) -> SpaceId {
        self.id
    }

    pub(crate) fn joined(&self) -> Result<Arc<Joined>, Failure> {
        self.link.joined()
    }

    /// What `work` ends with on the cluster, if it is not left yet: leaving
    /// it later does not fail the call.
    pub(crate) fn answer<A, W>(&self, work: A) -> impl Future<Output = Answer> + Send + use<A, W>
    where
        A: FnOnce(SpaceId, Arc<Joined>) -> W + Send + 'static,
        W: Future<Output = Answer> + Send + 'static,
    {
        let (here, joined) = (self.id, self.link.joined());
        async move {
            let joined = joined?;
            let came = work(here, Arc::clone(&joined)).await;
            joined.explained(came).await
        }
    }

    /// The value `key` holds, or nothing.
    pub fn get(&self, key: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let key = Raw::new(key);
        self.answer(move |here, joined| async move {
            Ok(joined.db().get(&frame::whole(here), &key).await?)
        })
    }

    /// The value `key` holds, after how much longer it is there, or nothing.
    pub fn get_expiring(&self, key: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let key = Raw::new(key);
        self.answer(move |here, joined| async move {
            let held = joined.db().get_expiring(&frame::whole(here), &key).await?;
            Ok(held.map(|(value, left)| frame::expiring(&value, left)))
        })
    }

    /// The values the keys of the frame `keys` hold, as a frame.
    pub fn get_many(&self, keys: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let keys = frame::keys(keys);
        self.answer(move |here, joined| async move {
            let held = joined.db().get_all(&frame::whole(here), &keys?).await?;
            Ok(Some(frame::values(&held)?))
        })
    }

    /// What [`Space::get_many`] answers, if a copy that is good is kept of each.
    #[must_use]
    pub fn copies(&self, keys: &[u8]) -> Option<Vec<u8>> {
        let joined = self.joined().ok()?;
        let copies = joined.copies()?.copies(self.id, &frame::keys(keys).ok()?)?;
        frame::values(&copies).ok()
    }

    /// The values the keys of the frame `keys` hold, as a frame, by the copies
    /// that are good. Of those it reads it keeps some.
    pub fn cached(&self, keys: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let keys = frame::keys(keys);
        self.answer(move |here, joined| async move {
            let held = joined.near()?.get(here, &keys?).await?;
            Ok(Some(frame::values(&held)?))
        })
    }

    /// The entries the window of the frame `asked` asks for, as a frame, unless
    /// `stop` comes first.
    pub fn range(&self, asked: &[u8], stop: Stop) -> impl Future<Output = Answer> + Send + use<> {
        let window = frame::window(asked);
        self.answer(move |here, joined| async move {
            let direct = Direct::new(joined.client());
            let entries = stop.or(direct.window(here, &window?), || true).await?;
            Ok(Some(frame::entries(&entries)?))
        })
    }

    /// The first of the entries [`Space::range`] answers, about a megabyte
    /// of them, and the frame to ask for the next with, as a frame.
    pub fn page(&self, asked: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let window = frame::window(asked);
        self.answer(move |here, joined| async move {
            let window = window?;
            let direct = Direct::new(joined.client());
            let entries = direct.window(here, &paged(&window)).await?;
            Ok(Some(frame::page(
                &entries,
                rest(&window, &entries).as_ref(),
            )?))
        })
    }

    /// Applies the writes of the frame `writes`, all or none, and answers
    /// what its adds came to, as a frame. When any has a condition, one
    /// shard must hold all their keys.
    pub fn write(&self, writes: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let writes = frame::writes(self.id, writes);
        self.answer(move |here, joined| async move {
            let (writes, keys) = writes?;
            let came = match writes {
                Writes::Plain(batch) => joined.db().write(batch).await.map(|()| None),
                Writes::Guarded(guarded) => {
                    let sums = joined.db().run(guarded).await;
                    sums.map(|sums| Some(frame::sums(&sums)))
                }
            };
            joined.wrote(here, &keys);
            Ok(came?)
        })
    }

    /// A transaction of the space.
    ///
    /// # Errors
    ///
    /// When the cluster was left.
    pub fn transact(&self) -> Result<Transaction, Failure> {
        Ok(Transaction::new(self.link.joined()?, self.id))
    }

    /// What `key` holds, to write to it while it still does.
    ///
    /// # Errors
    ///
    /// When it could not be read.
    pub fn look(&self, key: &[u8]) -> impl Future<Output = Result<Look, Failure>> + Send + use<> {
        let (space, key, joined) = (self.clone(), Raw::new(key), self.link.joined());
        async move {
            let (map, joined) = (frame::whole(space.id), joined?);
            let looked = joined.db().look(&map, &key).await;
            let (held, watched) = joined.explained(looked.map_err(Failure::from)).await?;
            Ok(Look {
                space,
                held,
                watched,
            })
        }
    }

    /// The look at a key that `token` is of.
    ///
    /// # Errors
    ///
    /// When it is of none.
    pub fn looked(&self, token: &[u8]) -> Result<Look, Failure> {
        Ok(Look {
            space: self.clone(),
            held: None,
            watched: Watched::decode(token)?,
        })
    }
}

/// The first page of `window`.
fn paged(window: &Window) -> Window {
    let limit = window.limit().within(PAGE);
    Window::new(window.span().clone(), window.order(), limit)
}

/// What of `window` its first page, `entries`, leaves to read, if there may be
/// more.
fn rest(window: &Window, entries: &[KeyValue]) -> Option<Window> {
    let _full = paged(window).full(entries)?;
    let limit = entries
        .iter()
        .fold(window.limit(), |left, (key, value)| left.after(key, value));
    let (last, _) = entries.last().filter(|_| !limit.is_reached())?;
    Some(Window::new(window.past(last)?, window.order(), limit))
}

/// What a key held as it was looked at.
#[derive(Debug, Clone)]
pub struct Look {
    space: Space,
    held: Option<Vec<u8>>,
    watched: Watched,
}

impl Look {
    /// The value it held, or nothing.
    #[must_use]
    pub fn held(&self) -> Option<&[u8]> {
        self.held.as_deref()
    }

    /// What [`Space::looked`] makes a look of again that can be written by, in
    /// another process too.
    ///
    /// # Errors
    ///
    /// When the key is longer than a frame can say.
    pub fn token(&self) -> Result<Vec<u8>, Failure> {
        let mut token = Vec::new();
        self.watched.encode(&mut token)?;
        Ok(token)
    }

    /// Applies the writes of the frame `writes` on the shard that holds the
    /// key, if it was not written since: otherwise the call fails as
    /// `conflict`.
    pub fn write(&self, writes: &[u8]) -> impl Future<Output = Answer> + Send + use<> {
        let guarded = frame::guarded(self.space.id, writes);
        let watched = self.watched.clone();
        self.space.answer(move |here, joined| async move {
            let (guarded, keys) = guarded?;
            let came = joined.db().run_while(guarded, watched).await;
            joined.wrote(here, &keys);
            came?;
            Ok(None)
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{End, Limit, Order, Span, Window};

    use super::{PAGE, rest};

    #[test]
    fn a_page_leaves_what_comes_after_it() {
        let big = vec![0; usize::try_from(PAGE).unwrap()];
        let small = |key: &str| (key.as_bytes().to_vec(), vec![1]);
        let large = (b"m".to_vec(), big);
        let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
        let window = |within, order, most| Window::new(within, order, Limit::entries(most));
        let back = window(span("a", "z"), Order::Descending, 5);
        assert_eq!(
            rest(&back, &[small("n"), large.clone()]),
            Some(window(span("a", "m"), Order::Descending, 3))
        );
        assert_eq!(rest(&back, &[small("n")]), None, "it was all there is");
        let two = window(span("a", "z"), Order::Ascending, 2);
        assert_eq!(rest(&two, &[small("b"), large.clone()]), None, "enough");
        let first = window(span("a", "m\0"), Order::Ascending, 5);
        assert_eq!(rest(&first, &[large]), None, "no key is left");
    }
}
