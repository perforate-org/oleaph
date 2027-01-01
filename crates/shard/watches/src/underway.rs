//! Results that calls are working out now, for whoever asks for the same
//! meanwhile.
//!
//! One waits only while it works out nothing itself. So whoever is waited for
//! waits for nobody, and no two wait for each other.

use std::collections::HashMap;
use std::sync::Arc;

use oleaph_storage::{Deadline, Version};
use parking_lot::{Condvar, Mutex};

use crate::results::{Made, Origin};
use crate::room::Name;

/// The results of a shard that are being worked out.
#[derive(Debug, Default)]
pub(crate) struct Underway(Mutex<HashMap<Name, Arc<Work>>>);

/// The work on one of them.
#[derive(Debug)]
pub(crate) struct Work {
    /// The version and the moment of the call that does it.
    seen: (Version, Deadline),
    went: Mutex<Went>,
    ended: Condvar,
}

/// How some work went.
#[derive(Debug, Clone)]
enum Went {
    /// It goes on.
    On,
    /// It came to this.
    Well(Made, Arc<Origin>),
    /// It ended without a result.
    Badly,
}

/// Who works a result out.
#[derive(Debug)]
pub(crate) enum Whose {
    /// Whoever asked, from now on.
    Own(Working),
    /// Another call, which began before.
    Another(Arc<Work>),
}

/// That a call works a result out, until this is dropped.
#[derive(Debug)]
pub(crate) struct Working {
    underway: Arc<Underway>,
    name: Name,
    work: Arc<Work>,
}

impl Underway {
    /// Who works out the result of `name` when a call wants it that sees the
    /// version and the moment `seen`.
    pub(crate) fn whose(self: &Arc<Self>, name: &Name, seen: (Version, Deadline)) -> Whose {
        let mut works = self.0.lock();
        if let Some(work) = works.get(name) {
            return Whose::Another(Arc::clone(work));
        }
        let work = Arc::new(Work {
            seen,
            went: Mutex::new(Went::On),
            ended: Condvar::new(),
        });
        let _none = works.insert(name.clone(), Arc::clone(&work));
        drop(works);
        Whose::Own(Working {
            underway: Arc::clone(self),
            name: name.clone(),
            work,
        })
    }

    /// Has nobody wait any more for what is worked out by now: the state became
    /// another.
    pub(crate) fn lose(&self) {
        self.0.lock().clear();
    }
}

impl Work {
    /// Whether it may come to what a call wants that sees `at` and `now`.
    pub(crate) fn may_serve(&self, (at, now): (Version, Deadline)) -> bool {
        self.seen.0 <= at && self.seen.1 <= now
    }

    /// Waits until it ends: the result, and what it was made from, if a call
    /// that sees just the version `at`, and the moment `now`, may have it.
    pub(crate) fn wait(&self, (at, now): (Version, Deadline)) -> Option<(Made, Arc<Origin>)> {
        let mut went = self.went.lock();
        self.ended
            .wait_while(&mut went, |went| matches!(went, Went::On));
        match &*went {
            Went::Well(made, origin) if made.is_of(at, now) => {
                Some((made.clone(), Arc::clone(origin)))
            }
            Went::Well(..) | Went::Badly | Went::On => None,
        }
    }

    /// How many wait for it, beside the call that does it.
    #[cfg(test)]
    pub(crate) fn waited_for(self: &Arc<Self>) -> usize {
        // The map has it, who does it, and whoever asks here.
        Arc::strong_count(self).saturating_sub(3)
    }

    fn end(&self, how: Went) {
        let mut went = self.went.lock();
        if matches!(*went, Went::On) {
            *went = how;
        }
        drop(went);
        let _woken = self.ended.notify_all();
    }
}

impl Working {
    /// Hands `made`, made from `origin`, to whoever waits for it.
    pub(crate) fn done(self, made: Made, origin: Arc<Origin>) {
        self.work.end(Went::Well(made, origin));
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        let mut works = self.underway.0.lock();
        let is_own = |work: &Arc<Work>| Arc::ptr_eq(work, &self.work);
        if works.get(&self.name).is_some_and(is_own) {
            let _work = works.remove(&self.name);
        }
        drop(works);
        self.work.end(Went::Badly);
    }
}
