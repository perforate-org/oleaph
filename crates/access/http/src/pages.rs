//! The pages a node keeps of what the apps' HTTP handlers drew, to serve
//! again until what they were drawn from changes.
//!
//! A handler lets the node keep its response to a `GET` by two headers:
//! [`CDN_CACHE_CONTROL`](oleaph_storage::CDN_CACHE_CONTROL), which any cache
//! on the server's side takes, says for how long, and
//! [`KEPT_WHILE`](oleaph_storage::KEPT_WHILE) which keys of the app are to
//! hold which values meanwhile. The node looks at those keys, and at which
//! version of the app is installed, before it serves the page again, so no
//! one gets a page older than what changed before they asked.
//!
//! A page kept was drawn from a request that says nothing but the address:
//! what one visitor sends shows to no other, whatever the app reads. The
//! first visitor of a page has their own drawn, from all they sent, and the
//! page to keep is drawn besides; unless the app lets pages of that
//! [`Kind`](crate::asked::Kind) be kept, as far as the node has seen
//! ([`Habits`]): then the page to keep is drawn at once, and is theirs too.
//!
//! In place of keys a handler may say that its response is to be kept while
//! nothing that it read changes. The page is then drawn with all of that
//! watched ([`Watcher`]), and the shards tell whether any of it changed before
//! the page is served again. Such a page is of no use once the server stopped,
//! so it is not on disk.
//!
//! It is kept in memory ([`Shelf`]), and on disk ([`Folder`]) if the server
//! has a directory for that: there it outlasts the server, which looks there
//! for a page before it has one drawn.
//!
//! `specs/pages/pages.qnt` checks the protocol, for one [`Slot`].

mod address;
mod folder;
mod habits;
mod page;
mod room;
mod shelf;
mod slot;
mod views;
pub(crate) mod watched;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use hyper::StatusCode;
use hyper::header::HeaderMap;
use tokio::sync::oneshot::Receiver;

use self::address::Name;
pub(crate) use self::address::{Address, origin};
use self::folder::Folder;
use self::habits::{Habits, Way};
use self::page::{Drawn, Fit, Page, Reader};
use self::shelf::Shelf;
use self::slot::{Came, Checked, Expected, Next, Served, Slot, Turn};
pub use self::views::{Viewed, Views};
use self::watched::Watcher;
use crate::Apps;
use crate::answer::Answer;
use crate::asked::numbered::called;
use crate::asked::rates::Tab;

/// How often a request looks for the page kept before it has its own drawn.
/// Two or three do, unless the page changes all the while: what comes of a
/// drawing that began after the request came answers it.
const LOOKS: usize = 8;

/// How much a server keeps of the pages apps drew, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Keeping {
    memory: usize,
    disk: Option<(PathBuf, usize)>,
}

impl Keeping {
    /// `bytes` of them at most, in memory alone.
    #[must_use]
    pub const fn in_memory(bytes: usize) -> Self {
        Self {
            memory: bytes,
            disk: None,
        }
    }

    /// Also `bytes` of them at most in files below `dir`, which is nobody
    /// else's.
    #[must_use]
    pub fn on_disk(self, dir: PathBuf, bytes: usize) -> Self {
        Self {
            disk: Some((dir, bytes)),
            ..self
        }
    }
}

impl Default for Keeping {
    /// 64 MiB, in memory alone.
    fn default() -> Self {
        Self::in_memory(64 << 20)
    }
}

/// The pages kept by one server.
pub(crate) struct Pages {
    shelf: Shelf,
    folder: Option<Arc<Folder>>,
    habits: Habits,
    /// What draws those that are kept while nothing they read changes, if
    /// anything does.
    watcher: Option<Arc<dyn Watcher>>,
}

impl fmt::Debug for Pages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pages")
            .field("shelf", &self.shelf)
            .field("folder", &self.folder)
            .finish_non_exhaustive()
    }
}

impl Pages {
    /// The pages kept as `keeping` says. Those on disk are looked through
    /// meanwhile. `watcher` draws those that are kept while nothing they read
    /// changes: without it none is.
    pub(crate) fn new(keeping: Keeping, watcher: Option<Arc<dyn Watcher>>) -> Self {
        let folder = keeping.disk.map(|(dir, most)| {
            let folder = Arc::new(Folder::new(dir, most));
            let looked = Arc::clone(&folder);
            drop(tokio::task::spawn_blocking(move || looked.look()));
            folder
        });
        Self {
            shelf: Shelf::new(keeping.memory),
            folder,
            habits: Habits::default(),
            watcher,
        }
    }

    /// The answer to a request with `headers` for the page at `address`:
    /// the page kept, once it checks out or is drawn again, or else what
    /// `own` comes to, which has the handler answer the request itself. What
    /// is burned to draw the page for this request is put on `tab`.
    pub(crate) async fn answer<A: Apps>(
        self: &Arc<Self>,
        apps: &Arc<A>,
        (address, headers, tab): (Address, &HeaderMap, &Tab),
        own: impl Future<Output = Answer> + Send,
    ) -> Answer {
        let reader = Reader::of(headers);
        let name = address.name();
        let address = Arc::new(address);
        let viewed = |slot| View {
            pages: Arc::clone(self),
            apps: Arc::clone(apps),
            address: Arc::clone(&address),
            name,
            slot,
            tab: tab.clone(),
        };
        let noted = |served| {
            if let Some(views) = apps.views() {
                views.note((address.space(), address.app()), served);
            }
        };
        let expected = self.habits.expected(&address.kind());
        let slot = match (self.found(&name).await, expected) {
            (None, Expected::Kept) => Some(self.shelf.place(&name)),
            (found, _) => found,
        };
        if let Some(slot) = slot
            && let Some((page, served)) = viewed(slot).kept(expected).await
        {
            noted(Some(served));
            return page.answer(&reader, served.status());
        }
        let drawn = Drawn::of(own.await, None);
        match &drawn {
            Drawn::Unwatched(_) if self.watcher.is_some() => {
                self.habits.learn(&address.kind(), &drawn);
            }
            Drawn::Unwatched(page) => {
                noted(None);
                return page.answer(&reader, Served::Own.status());
            }
            Drawn::Page(_) | Drawn::Passing(_) | Drawn::Failed(_) => {}
        }
        match drawn {
            Drawn::Page(page) | Drawn::Unwatched(page) => {
                noted(Some(Served::Own));
                viewed(self.shelf.place(&name)).refresh();
                page.answer(&reader, Served::Own.status())
            }
            Drawn::Passing(answer) | Drawn::Failed(answer) => {
                noted(None);
                answer
            }
        }
    }

    /// The slot of the page `name`, if there is one, or if the page is on
    /// disk.
    async fn found(&self, name: &Name) -> Option<Arc<Slot>> {
        // Noted there too, for the pages asked for most to be those that stay
        // there.
        let folder = self.folder.as_ref().filter(|folder| folder.find(name));
        if let Some(slot) = self.shelf.find(name) {
            return Some(slot);
        }
        let (folder, name) = (Arc::clone(folder?), *name);
        let read = tokio::task::spawn_blocking(move || folder.read(&name));
        let page = read.await.ok()??;
        let slot = self.shelf.place(&name);
        let size = slot.recall(page);
        self.shelf.weigh(&name, &slot, Some(size));
        Some(slot)
    }

    /// Has what is on disk of the page `name` be what was `drawn`.
    async fn store(&self, name: Name, drawn: Drawn) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let stored = tokio::task::spawn_blocking(move || match drawn {
            Drawn::Page(page) if !page.is_of_this_run() => folder.write(&name, &page),
            Drawn::Page(_) | Drawn::Unwatched(_) | Drawn::Passing(_) => folder.forget(&name),
            Drawn::Failed(_) => {}
        });
        // A page that is not there is drawn again.
        let _stored = stored.await;
    }
}

/// The slot of one page, and what checks and draws it.
struct View<A> {
    pages: Arc<Pages>,
    apps: Arc<A>,
    address: Arc<Address>,
    name: Name,
    slot: Arc<Slot>,
    /// Who pays for the page that is drawn because of this view.
    tab: Tab,
}

impl<A> Clone for View<A> {
    fn clone(&self) -> Self {
        Self {
            pages: Arc::clone(&self.pages),
            apps: Arc::clone(&self.apps),
            address: Arc::clone(&self.address),
            name: self.name,
            slot: Arc::clone(&self.slot),
            tab: self.tab.clone(),
        }
    }
}

impl<A: Apps> View<A> {
    /// The page the slot keeps for a request that comes now, once it checks
    /// out or is drawn again, or for the first time if it is `expected` to be
    /// kept; or `None` when it keeps none, or none that does within
    /// [`LOOKS`].
    async fn kept(&self, mut expected: Expected) -> Option<(Arc<Page>, Served)> {
        let came = self.slot.come();
        for _ in 0..LOOKS {
            let next = self.slot.next(came, expected);
            // What was expected in vain is not again.
            expected = Expected::Unknown;
            let found = match next {
                Next::Own => return None,
                Next::Drawn(drawn, turn) => {
                    self.drawn_by(turn);
                    drawn.await.ok().flatten()
                }
                Next::Checked(checked, turn) => self.checked(came, (checked, turn)).await,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The page for the request that came at `came` once a check, which it
    /// begins if it is its `turn`, told of it: `None` when it is to look
    /// again.
    async fn checked(
        &self,
        came: Came,
        (checked, turn): (Receiver<Checked>, Turn),
    ) -> Option<(Arc<Page>, Served)> {
        if turn.is_first() {
            drop(tokio::spawn(self.clone().check()));
        }
        let (page, holds) = checked.await.ok()??;
        match page.fit(holds) {
            Fit::Good => Some((page, Served::Hit)),
            Fit::Old => {
                self.refresh();
                Some((page, Served::Stale))
            }
            Fit::Gone => {
                let (drawn, first) = self.slot.renew(came, &page)?;
                self.drawn_by(first);
                drawn.await.ok()?
            }
        }
    }

    /// Has the page drawn, unless it is being drawn, while nobody waits for
    /// it.
    fn refresh(&self) {
        self.drawn_by(self.slot.refresh());
    }

    /// Has the page drawn if it is the `turn` of who asks.
    fn drawn_by(&self, turn: Turn) {
        if turn.is_first() {
            drop(tokio::spawn(self.clone().draw()));
        }
    }

    /// Checks the page for all who ask, group after group, until nobody
    /// does.
    async fn check(self) {
        while let Some(group) = self.slot.group() {
            let checked = match group.page() {
                Some(page) => {
                    let holds = page.check(self.apps.as_ref(), &self.address).await;
                    Some((Arc::clone(page), holds))
                }
                None => None,
            };
            group.tell(&checked);
        }
    }

    /// Draws the page, whatever becomes of the requests that wait for it,
    /// and has the slot keep it.
    async fn draw(self) {
        let kind = self.address.kind();
        let habits = &self.pages.habits;
        let mut drawn = self.drawn(habits.way(&kind)).await;
        habits.learn(&kind, &drawn);
        if matches!(drawn, Drawn::Unwatched(_)) && self.pages.watcher.is_some() {
            // It is the first of its kind to say so, or something it read
            // changed meanwhile.
            drawn = self.drawn(Way::Watched).await;
            habits.learn(&kind, &drawn);
        }
        let drawn = packed(drawn).await;
        let size = self.slot.drew(&drawn);
        self.pages.shelf.weigh(&self.name, &self.slot, size);
        self.pages.store(self.name, drawn).await;
    }

    /// What drawing the page in this `way` comes to.
    async fn drawn(&self, way: Way) -> Drawn {
        let call = match self.address.call() {
            Ok(call) => (self.address.space(), call),
            Err(unasked) => return Drawn::of(Answer::unasked(unasked), None),
        };
        let watcher = self.pages.watcher.as_ref();
        let (called, read) = match watcher.filter(|_| way == Way::Watched) {
            Some(watcher) => watcher.run(call, &self.tab).await,
            None => (called(self.apps.as_ref(), call, &self.tab).await, None),
        };
        Drawn::of(Answer::visited(called), read)
    }
}

/// What was `drawn`, a page in fewer bytes, off the threads that answer: it
/// takes a millisecond or so.
async fn packed(drawn: Drawn) -> Drawn {
    if !drawn.is_long() {
        return drawn;
    }
    match tokio::task::spawn_blocking(|| drawn.packed()).await {
        Ok(drawn) => drawn,
        Err(failed) => {
            let why = failed.to_string();
            Drawn::Failed(Answer::why(StatusCode::INTERNAL_SERVER_ERROR, why))
        }
    }
}

#[cfg(test)]
mod tests;
