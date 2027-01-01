//! What is read for each of the results that a call works out, one within
//! another.

use std::mem;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_graph::Spots;
use oleaph_storage::{Deadline, Witness};
use parking_lot::Mutex;

use crate::reads::{Reads, Recorder};
use crate::results::{Origin, Other};
use crate::room::Name;

/// How many others a result is made from at most, so that few have to be
/// looked at to tell whether it stands: one that asks for more is taken to have
/// read itself what was read for them.
pub(super) const MOST_OTHERS: usize = 32;

/// Notes what is read for each of the results that a call works out, one within
/// another, and for whoever wants to know what all of the call reads.
#[derive(Debug, Default)]
pub(super) struct Layers {
    whole: Option<Arc<Recorder>>,
    /// The innermost last.
    within: Mutex<Vec<Layer>>,
}

/// What a call does before it goes on with what it did.
#[derive(Debug)]
enum Layer {
    /// It works a result out.
    Work(Work),
    /// It finds out whether a result stands. Nothing is made of what it asks
    /// for meanwhile.
    Check(Check),
}

/// What was read for a result so far.
#[derive(Debug, Default)]
pub(super) struct Work {
    reads: Reads,
    others: Vec<Other>,
    /// What was read for the others.
    beneath: Reads,
    /// When the first of all that was found goes by itself, if some does.
    until: Option<Deadline>,
}

/// The work that it takes to tell whether the result of `name` stands.
#[derive(Debug)]
struct Check {
    name: Name,
    /// The others that were asked for.
    asked: Vec<Arc<[u8]>>,
}

impl Work {
    /// What a result is made from that came of this, what was read for that
    /// beside, and when the first of it all goes, if any does.
    pub(super) fn into_parts(self) -> (Origin, Reads, Option<Deadline>) {
        let (mut reads, mut others, mut beneath) = (self.reads, self.others, self.beneath);
        if others.len() > MOST_OTHERS {
            others.clear();
            reads.add(&mem::take(&mut beneath));
        }
        (Origin::new(reads, others), beneath, self.until)
    }

    /// Notes that it is made from `other`.
    fn takes(&mut self, other: Other) {
        if self.others.len() <= MOST_OTHERS && !self.others.contains(&other) {
            self.others.push(other);
        }
    }

    fn expires(&mut self, until: Option<Deadline>) {
        self.until = [self.until, until].into_iter().flatten().min();
    }
}

impl Layers {
    /// Those of a call of which `whole` notes all.
    pub(super) fn new(whole: Option<Arc<Recorder>>) -> Self {
        Self {
            whole,
            within: Mutex::default(),
        }
    }

    /// What is read from now on is for a result within the last.
    pub(super) fn begin(&self) {
        self.within.lock().push(Layer::Work(Work::default()));
    }

    /// What was read for the last result.
    pub(super) fn end(&self) -> Work {
        let last = self.within.lock().pop();
        match last {
            Some(Layer::Work(work)) => work,
            Some(Layer::Check(_)) | None => Work::default(),
        }
    }

    /// What is asked for from now on tells whether the result of `name` stands,
    /// for which the others `asked` were asked for.
    pub(super) fn check(&self, name: Name, asked: Vec<Arc<[u8]>>) {
        let check = Check { name, asked };
        self.within.lock().push(Layer::Check(check));
    }

    /// Goes on with `name`: what was asked for to tell whether it stands, if it
    /// is what the last asked that for.
    pub(super) fn checked(&self, name: &Name) -> Vec<Arc<[u8]>> {
        let is_it = |last: &mut Layer| matches!(last, Layer::Check(check) if check.name == *name);
        let last = self.within.lock().pop_if(is_it);
        match last {
            Some(Layer::Check(check)) => check.asked,
            Some(Layer::Work(_)) | None => Vec::new(),
        }
    }

    /// Whether anyone wants to know what is read now.
    pub(super) fn is_noting(&self) -> bool {
        match self.within.lock().last() {
            Some(Layer::Work(_)) => true,
            Some(Layer::Check(_)) => false,
            None => self.whole.is_some(),
        }
    }

    /// Notes that a result was asked for, `other` if it is kept, for which
    /// `reads` were made in all, and that those stand until `until`.
    pub(super) fn found(&self, other: Option<Other>, reads: &Reads, until: Option<Deadline>) {
        let whole = self.note(|work| {
            work.expires(until);
            let into = if let Some(other) = other {
                work.takes(other);
                &mut work.beneath
            } else {
                &mut work.reads
            };
            into.add(reads);
        });
        if let Some(whole) = whole {
            whole.add(reads, until);
        }
    }

    /// Has the work that goes on `note` something: who wants to know it instead
    /// when there is none.
    fn note(&self, note: impl FnOnce(&mut Work)) -> Option<&Recorder> {
        match self.within.lock().last_mut() {
            Some(Layer::Work(work)) => note(work),
            Some(Layer::Check(_)) => {}
            None => return self.whole.as_deref(),
        }
        None
    }
}

impl Witness for Layers {
    fn key(&self, key: &[u8]) {
        if let Some(whole) = self.note(|work| work.reads.key(key)) {
            whole.key(key);
        }
    }

    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        if let Some(whole) = self.note(|work| work.reads.keys(start, end)) {
            whole.keys(start, end);
        }
    }

    fn spots(&self, spots: Spots) {
        if let Some(whole) = self.note(|work| work.reads.spots(&spots)) {
            whole.spots(spots);
        }
    }

    fn expires(&self, deadline: Deadline) {
        if let Some(whole) = self.note(|work| work.expires(Some(deadline))) {
            whole.expires(deadline);
        }
    }
}
