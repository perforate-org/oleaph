//! The results of one call, kept for the calls after it.

use std::ops::Bound;
use std::sync::Arc;

use oleaph_graph::Spots;
use oleaph_storage::{Deadline, Version, Witness, Working};
use parking_lot::Mutex;

use crate::reads::{Layers, Recorded, Recorder};
use crate::results::{Made, Name};
use crate::underway::{self, Whose};
use crate::watches::Watches;

/// What a call finds and leaves of the results that a shard keeps. It has to
/// be the [`Witness`] of all that the call reads.
#[derive(Debug)]
pub struct Shelf {
    watches: Arc<Watches>,
    /// Whose results they are.
    owner: Arc<[u8]>,
    /// The version of which the call sees all.
    at: Version,
    /// The moment it judges by what is gone.
    now: Deadline,
    layers: Layers,
    /// What tells others of the results that the call works out, the innermost
    /// last: none of those that another call works out too.
    working: Mutex<Vec<Option<underway::Working>>>,
}

impl Shelf {
    /// That of a call of `owner` in the results of `watches`, which sees all up
    /// to the version `at` at the moment `now`. `whole` notes all that it is
    /// made of, if someone wants to know.
    #[must_use]
    pub fn new(
        watches: Arc<Watches>,
        owner: Vec<u8>,
        (at, now): (Version, Deadline),
        whole: Option<Arc<Recorder>>,
    ) -> Self {
        Self {
            watches,
            owner: owner.into(),
            at,
            now,
            layers: Layers::new(whole),
            working: Mutex::default(),
        }
    }

    fn name(&self, question: &[u8]) -> Name {
        Name::new(Arc::clone(&self.owner), question)
    }

    const fn seen(&self) -> (Version, Deadline) {
        (self.at, self.now)
    }

    /// The result of `name` that is kept.
    fn find(&self, name: &Name) -> Option<Arc<[u8]>> {
        let found = self.watches.kept(name, self.seen(), |reads, made| {
            self.layers.found(reads, made.ends());
        });
        found.map(Made::into_result)
    }

    /// The result of `name` once `work`, which another call does, ended.
    fn wait(&self, name: &Name, work: &underway::Work) -> Option<Arc<[u8]>> {
        if !self.layers.is_outside() || !work.may_serve(self.seen()) {
            return None;
        }
        if let Some((made, reads)) = work.wait(self.seen()) {
            self.layers.found(&reads, made.ends());
            return Some(made.into_result());
        }
        self.find(name)
    }
}

impl Working for Shelf {
    fn recall(&self, question: &[u8]) -> Option<Arc<[u8]>> {
        let name = self.name(question);
        if let Some(found) = self.find(&name) {
            return Some(found);
        }
        let mut whose = self.watches.whose(&name, self.seen());
        if let Whose::Another(work) = &whose {
            if let Some(found) = self.wait(&name, work) {
                return Some(found);
            }
            whose = self.watches.whose(&name, self.seen());
        }
        let own = match whose {
            Whose::Own(working) => Some(working),
            Whose::Another(_) => None,
        };
        self.working.lock().push(own);
        self.layers.begin();
        None
    }

    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>) {
        let Recorded { reads, until, .. } = self.layers.end();
        let working = self.working.lock().pop().flatten();
        if let Some((result, cost)) = worked {
            let made = Made::new(result, self.seen(), cost).until(until);
            let reads = Arc::new(reads);
            let keeping = (self.name(question), made.clone());
            let _kept = self.watches.keep(keeping, Arc::clone(&reads));
            if let Some(working) = working {
                working.done(made, reads);
            }
        }
    }
}

impl Witness for Shelf {
    fn key(&self, key: &[u8]) {
        self.layers.key(key);
    }

    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        self.layers.keys(start, end);
    }

    fn spots(&self, spots: Spots) {
        self.layers.spots(spots);
    }

    fn expires(&self, deadline: Deadline) {
        self.layers.expires(deadline);
    }
}

#[cfg(test)]
mod tests;
