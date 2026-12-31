//! The page kept of one address, and the requests that wait for it.
//!
//! What is done here in one step is one action of `specs/pages/pages.qnt`:
//! requests that come together share a check of the page and a drawing of
//! it, but none takes part in one that began before it came, as what that
//! read may be older than what the request must see.

use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::oneshot::{Receiver, Sender, channel};

use super::page::{Drawn, Holds, Page};

/// What a check told: the page checked, and whether what it was drawn from
/// holds; or that there was none.
pub(crate) type Checked = Option<(Arc<Page>, Holds)>;

/// What a drawing came to for a request that waited: the page to answer
/// with, or that it is to look again.
pub(crate) type Answered = Option<(Arc<Page>, Served)>;

/// The requests that one check answers, and the page to check, if one is
/// kept.
#[derive(Debug)]
pub(crate) struct Group {
    page: Option<Arc<Page>>,
    asked: Vec<Sender<Checked>>,
}

impl Group {
    /// The page to check, if one is kept.
    pub(super) const fn page(&self) -> Option<&Arc<Page>> {
        self.page.as_ref()
    }

    /// Tells all of them what the check came to.
    pub(super) fn tell(self, checked: &Checked) {
        for asker in self.asked {
            // One who left asks no more.
            let _left = asker.send(checked.clone());
        }
    }
}

/// The page kept of one address, if any.
#[derive(Debug, Default)]
pub(crate) struct Slot(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    page: Option<Arc<Page>>,
    /// How many requests came.
    came: u64,
    /// The requests that wait for the check after the one that is on, if
    /// one is.
    checking: Option<Vec<Sender<Checked>>>,
    drawing: Option<Drawing>,
}

/// A drawing that is on.
#[derive(Debug)]
struct Drawing {
    /// How many requests had come as it began.
    began: u64,
    waiting: Vec<(Came, Sender<Answered>)>,
}

/// When a request came: how many had come before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Came(u64);

/// Whether a request is the first to ask for something, and so has it done
/// for the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    First,
    Later,
}

impl Turn {
    pub(super) fn is_first(self) -> bool {
        self == Self::First
    }
}

/// What a request does next.
#[derive(Debug)]
pub(crate) enum Next {
    /// It has the handler answer it: no page is kept.
    Own,
    /// It waits for the first page to keep, which it has drawn if it is its
    /// turn.
    Drawn(Receiver<Answered>, Turn),
    /// It waits for a check of the page kept.
    Checked(Receiver<Checked>, Turn),
}

/// Whether a page that is not kept is one that may be, as far as anyone can
/// tell before it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expected {
    /// It is: it is drawn to keep at once.
    Kept,
    /// Nobody knows.
    Unknown,
}

/// How a page came to be served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Served {
    /// It was kept.
    Hit,
    /// It was kept, and is out of date: it is drawn again meanwhile, or
    /// could not be.
    Stale,
    /// It was drawn again first.
    Renewed,
    /// None was kept: it was drawn to keep.
    First,
    /// None was kept: it was drawn for who asked.
    Own,
}

impl Served {
    /// What `Cache-Status` (RFC 9211) tells of it.
    pub(super) const fn status(self) -> &'static str {
        match self {
            Self::Hit => "oleaph; hit",
            Self::Stale => "oleaph; hit; detail=stale",
            Self::Renewed => "oleaph; fwd=stale; stored",
            Self::First => "oleaph; fwd=uri-miss; stored",
            Self::Own => "oleaph; fwd=uri-miss",
        }
    }
}

impl Slot {
    /// A request comes.
    pub(super) fn come(&self) -> Came {
        self.0.lock().come()
    }

    /// What the request that came at `came` does next, for a page that is
    /// `expected`.
    pub(super) fn next(&self, came: Came, expected: Expected) -> Next {
        self.0.lock().next(came, expected)
    }

    /// The page to check, and all who wait for that by now; `None`, and the
    /// checks end, when nobody does.
    pub(super) fn group(&self) -> Option<Group> {
        self.0.lock().group()
    }

    /// The request that came at `came` waits for another page than `page`,
    /// which does not do any more. `None` when that is no longer the one
    /// kept, and the request is to look again.
    pub(super) fn renew(&self, came: Came, page: &Arc<Page>) -> Option<(Receiver<Answered>, Turn)> {
        self.0.lock().renew(came, page)
    }

    /// The page is to be drawn, while nobody waits for it.
    pub(super) fn refresh(&self) -> Turn {
        self.0.lock().begin()
    }

    /// `page`, which was drawn once, is kept again, unless another is: the
    /// bytes of the one kept now.
    pub(super) fn recall(&self, page: Page) -> usize {
        self.0.lock().recall(page)
    }

    /// The drawing that was on came to `drawn`: a page is kept, and answers
    /// the requests that had come as the drawing began; the others look
    /// again. If it failed, the page kept before answers them. The bytes of
    /// the page kept now, if there is one.
    pub(super) fn drew(&self, drawn: &Drawn) -> Option<usize> {
        let (drawing, answered, size) = self.0.lock().drew(drawn);
        if let Some(drawing) = drawing {
            drawing.answer(&answered);
        }
        size
    }
}

impl State {
    const fn come(&mut self) -> Came {
        let came = Came(self.came);
        self.came = self.came.saturating_add(1);
        came
    }

    fn next(&mut self, came: Came, expected: Expected) -> Next {
        if self.page.is_none() {
            let turn = match expected {
                Expected::Kept => self.begin(),
                Expected::Unknown => Turn::Later,
            };
            let drawing = self.drawing.as_mut();
            return drawing.map_or(Next::Own, |drawing| Next::Drawn(drawing.wait(came), turn));
        }
        let (asker, checked) = channel();
        let turn = if let Some(group) = &mut self.checking {
            group.push(asker);
            Turn::Later
        } else {
            self.checking = Some(vec![asker]);
            Turn::First
        };
        Next::Checked(checked, turn)
    }

    fn group(&mut self) -> Option<Group> {
        let asked = self.checking.take().filter(|asked| !asked.is_empty())?;
        self.checking = Some(Vec::new());
        let page = self.page.clone();
        Some(Group { page, asked })
    }

    fn renew(&mut self, came: Came, page: &Arc<Page>) -> Option<(Receiver<Answered>, Turn)> {
        if !Arc::ptr_eq(self.page.as_ref()?, page) {
            return None;
        }
        let turn = self.begin();
        let drawn = self.drawing.as_mut()?.wait(came);
        Some((drawn, turn))
    }

    fn recall(&mut self, page: Page) -> usize {
        self.page.get_or_insert_with(|| Arc::new(page)).size()
    }

    /// The drawing that was on came to `drawn`: it, what answers those who
    /// were there as it began, and the bytes of the page kept now.
    fn drew(&mut self, drawn: &Drawn) -> (Option<Drawing>, Answered, Option<usize>) {
        let answered = match drawn {
            Drawn::Page(page) => {
                let before = self.page.replace(Arc::clone(page));
                let served = before.map_or(Served::First, |_| Served::Renewed);
                Some((Arc::clone(page), served))
            }
            Drawn::Unwatched(_) | Drawn::Passing(_) => {
                self.page = None;
                None
            }
            Drawn::Failed(_) => {
                let kept = self.page.clone();
                kept.map(|page| (page, Served::Stale))
            }
        };
        let size = self.page.as_ref().map(|page| page.size());
        (self.drawing.take(), answered, size)
    }

    /// A drawing begins, unless one is on.
    fn begin(&mut self) -> Turn {
        if self.drawing.is_some() {
            return Turn::Later;
        }
        self.drawing = Some(Drawing {
            began: self.came,
            waiting: Vec::new(),
        });
        Turn::First
    }
}

impl Drawing {
    /// Has the request that came at `came` wait for it.
    fn wait(&mut self, came: Came) -> Receiver<Answered> {
        let (asker, answered) = channel();
        self.waiting.push((came, asker));
        answered
    }

    /// Answers those who had come as it began with `answered`, and has the
    /// others look again.
    fn answer(self, answered: &Answered) {
        for (came, asker) in self.waiting {
            let there = came.0 < self.began;
            // One who left waits no more.
            let _left = asker.send(there.then(|| answered.clone()).flatten());
        }
    }
}
