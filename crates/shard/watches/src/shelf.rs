//! The results of one call, kept for the calls after it.

use std::ops::Bound;
use std::sync::Arc;

use oleaph_graph::Spots;
use oleaph_storage::{Deadline, Recalled, Version, Witness, Working};
use parking_lot::Mutex;

use self::layers::Layers;
use crate::reads::{Reads, Recorded, Recorder};
use crate::results::underway::{self, Whose};
use crate::results::{Look, Made, Other};
use crate::room::Name;
use crate::watches::{Keeping, Watches};

mod layers;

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

    /// What is known of the result of `name`. If it stands, what is made of it
    /// stands on it too.
    fn look(&self, name: &Name) -> Look {
        let mut read = self.layers.is_noting().then(Recorded::default);
        let look = self.watches.look(name, self.seen(), read.as_mut());
        if let (Look::Stands(made), Some(read)) = (&look, read) {
            self.finds((name, made), &read.reads, read.until);
        }
        look
    }

    /// Notes that `made` was found as the result of `name`, for which `reads` were
    /// made, which stand until `until`.
    fn finds(&self, (name, made): (&Name, &Made), reads: &Reads, until: Option<Deadline>) {
        let other = Other::new(name.question(), made);
        self.layers.found(Some(other), reads, until);
    }

    /// What is known of the result of `name` once `work`, which another call
    /// does, ended: `None` when the call does not wait for that.
    fn wait(&self, name: &Name, work: &underway::Work) -> Option<Look> {
        if !self.working.lock().is_empty() || !work.may_serve(self.seen()) {
            return None;
        }
        match work.wait(self.seen()) {
            // Whether others that it was made from stand too is for a look to say.
            Some((made, origin)) if origin.is_alone() => {
                self.finds((name, &made), origin.reads(), made.ends());
                Some(Look::Stands(made))
            }
            Some(_) | None => Some(self.look(name)),
        }
    }

    /// What the call learns from `look` of the result of `name`, for which the
    /// others `asked` were asked for: `None` when it has to work it out.
    fn learns(&self, look: Look, name: &Name, asked: &[Arc<[u8]>]) -> Option<Recalled> {
        match look {
            Look::Stands(made) => Some(Recalled::Kept(made.into_result())),
            Look::First(question) if !asked.contains(&question) => {
                let asked = asked.iter().chain([&question]).cloned().collect();
                self.layers.check(name.clone(), asked);
                Some(Recalled::First(question))
            }
            // What was asked for came to nothing that is kept.
            Look::First(_) | Look::Gone => None,
        }
    }
}

impl Working for Shelf {
    fn recall(&self, question: &[u8]) -> Recalled {
        let name = self.name(question);
        let asked = self.layers.checked(&name);
        if let Some(learnt) = self.learns(self.look(&name), &name, &asked) {
            return learnt;
        }
        let mut whose = self.watches.whose(&name, self.seen());
        if let Whose::Another(work) = &whose {
            let look = self.wait(&name, work);
            if let Some(learnt) = look.and_then(|look| self.learns(look, &name, &asked)) {
                return learnt;
            }
            whose = self.watches.whose(&name, self.seen());
        }
        let own = match whose {
            Whose::Own(working) => Some(working),
            Whose::Another(_) => None,
        };
        self.working.lock().push(own);
        self.layers.begin();
        Recalled::Begun
    }

    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>) {
        let (origin, beneath, until) = self.layers.end().into_parts();
        let origin = Arc::new(origin);
        let working = self.working.lock().pop().flatten();
        let other = worked.and_then(|(result, cost)| {
            let made = Made::new(result, self.seen(), cost).until(until);
            let name = self.name(question);
            let other = Other::new(name.question(), &made);
            let keeping = self.watches.keep((name, made.clone()), Arc::clone(&origin));
            if let Some(working) = working {
                working.done(made, Arc::clone(&origin));
            }
            (keeping == Keeping::Kept).then_some(other)
        });
        let mut reads = beneath;
        origin.add_to(&mut reads);
        self.layers.found(other, &reads, until);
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
