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
//! `specs/pages/pages.qnt` checks the protocol, for one [`Slot`].

mod address;
mod habits;
mod page;
mod shelf;
mod slot;

use std::sync::Arc;

use hyper::StatusCode;
use hyper::header::HeaderMap;
use tokio::sync::oneshot::Receiver;

pub(crate) use self::address::Address;
use self::habits::Habits;
use self::page::{Drawn, Fit, Page, Reader};
use self::shelf::Shelf;
use self::slot::{Came, Checked, Expected, Next, Served, Slot, Turn};
use crate::Apps;
use crate::answer::Answer;

/// How often a request looks for the page kept before it has its own drawn.
/// Two or three do, unless the page changes all the while: what comes of a
/// drawing that began after the request came answers it.
const LOOKS: usize = 8;

/// The pages kept by one server.
#[derive(Debug, Default)]
pub(crate) struct Pages {
    shelf: Shelf,
    habits: Habits,
}

impl Pages {
    /// The answer to a request with `headers` for the page at `address`:
    /// the page kept, once it checks out or is drawn again, or else what
    /// `own` comes to, which has the handler answer the request itself.
    pub(crate) async fn answer<A: Apps>(
        self: &Arc<Self>,
        apps: &Arc<A>,
        (address, headers): (Address, &HeaderMap),
        own: impl Future<Output = Answer> + Send,
    ) -> Answer {
        let reader = Reader::of(headers);
        let address = Arc::new(address);
        let viewed = |slot| Viewed {
            pages: Arc::clone(self),
            apps: Arc::clone(apps),
            address: Arc::clone(&address),
            slot,
        };
        let expected = self.habits.expected(&address.kind());
        let slot = match expected {
            Expected::Kept => Some(self.shelf.place(&address)),
            Expected::Unknown => self.shelf.find(&address),
        };
        if let Some(slot) = slot
            && let Some((page, served)) = viewed(slot).kept(expected).await
        {
            return page.answer(&reader, served.status());
        }
        match Drawn::of(own.await) {
            Drawn::Page(page) => {
                viewed(self.shelf.place(&address)).refresh();
                page.answer(&reader, Served::Own.status())
            }
            Drawn::Passing(answer) | Drawn::Failed(answer) => answer,
        }
    }
}

/// The slot of one page, and what checks and draws it.
struct Viewed<A> {
    pages: Arc<Pages>,
    apps: Arc<A>,
    address: Arc<Address>,
    slot: Arc<Slot>,
}

impl<A> Clone for Viewed<A> {
    fn clone(&self) -> Self {
        Self {
            pages: Arc::clone(&self.pages),
            apps: Arc::clone(&self.apps),
            address: Arc::clone(&self.address),
            slot: Arc::clone(&self.slot),
        }
    }
}

impl<A: Apps> Viewed<A> {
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
        let answer = match self.address.call() {
            Ok(call) => {
                let namespace = self.address.namespace();
                Answer::visited(self.apps.call(namespace, call).await)
            }
            Err(unasked) => Answer::unasked(unasked),
        };
        let drawn = packed(Drawn::of(answer)).await;
        self.pages.habits.learn(&self.address.kind(), &drawn);
        let size = self.slot.drew(drawn);
        self.pages.shelf.weigh(&self.address, &self.slot, size);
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
